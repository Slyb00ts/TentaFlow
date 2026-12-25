// =============================================================================
// File: tables/queries.rs - the queries of people, while they run.
//
//       A query is started, its answer is asked for part by part, and it can
//       be stopped. Trino asks here before it does anything (`decide`), and a
//       running query is weighed again twice a second: it stops when a right
//       it started with is gone, when the account is switched off, when the
//       person signs out, and when nobody asks for its answer any more.
//
//       Every query is written down when it ends (`journal.rs`), without what
//       was asked: a query may have somebody's number in it.
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use parking_lot::Mutex;
use serde_json::Value;
use tentaflow_tables::decide::{Input, Need};
use tentaflow_tables::runs::{self, End, Limits, Piece};
use tentaflow_tables::trino::{self, Asker, Column, Trino};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::journal::{Entry, Journal, Used, RUNNING};
use crate::db::repository::tables_collections::{self as repo, Level};
use crate::db::DbPool;

/// How long the page waits for the next part before it is told that there is
/// nothing yet.
const PART_WAITS: Duration = Duration::from_secs(2);
/// A page that does not ask for so long is closed.
const SILENCE: Duration = Duration::from_secs(15);
/// The last part can be asked for so long after the end.
const KEPT: Duration = Duration::from_secs(60);
/// The most rows of one part.
const PART_ROWS: usize = 2_000;
/// Queries of one person at once.
const AT_ONCE: usize = 5;

/// What the app lets a person do at this moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    Use,
    Administer,
}

/// Asks the app and the account; `None`: nothing any more.
pub type Passes = Arc<dyn Fn() -> Option<Pass> + Send + Sync>;

/// Why a query was stopped from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    Person,
    SignedOut,
    Silence,
}

/// How a query ended. `code` goes to the journal, and a page words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub code: &'static str,
    /// The person's own mistake in the words of Trino.
    pub said: Option<String>,
}

pub struct Run {
    user_id: String,
    csv: bool,
    passes: Passes,
    pieces: tokio::sync::Mutex<mpsc::Receiver<Piece>>,
    /// Tables the query was let into, and what for.
    touched: Mutex<BTreeMap<(String, String), Level>>,
    /// Tables, or a schema with no table, the query was not let into.
    refused: Mutex<BTreeMap<(String, String), Level>>,
    asked: Mutex<Instant>,
    cause: OnceLock<Cause>,
    ended: watch::Receiver<Option<Ended>>,
}

/// A part of an answer; empty and without an end: nothing came yet.
#[derive(Debug, Default)]
pub struct Part {
    pub columns: Option<Vec<Column>>,
    pub rows: Vec<Vec<Value>>,
    pub ended: Option<Ended>,
}

/// The queries of this node that run, or just ended.
static RUNS: Mutex<Option<HashMap<String, Arc<Run>>>> = Mutex::new(None);

fn with_runs<T>(work: impl FnOnce(&mut HashMap<String, Arc<Run>>) -> T) -> T {
    work(RUNS.lock().get_or_insert_with(HashMap::new))
}

/// Answers Trino whether a person may do something. No answer is a refusal, so
/// a database that does not read refuses.
pub fn decide(db: &DbPool, input: &Input) -> bool {
    let identity = &input.context.identity;
    let number = identity.extra_credentials.get("run");
    let run = number.and_then(|n| with_runs(|all| all.get(n).cloned()));
    let Some(run) = run.filter(|r| r.user_id == identity.user) else {
        return false;
    };
    crate::dispatch::run_sync_handler(|| {
        run.may(db, input).unwrap_or_else(|e| {
            tracing::warn!("tables: a right was not read: {e:#}");
            false
        })
    })
}

impl Run {
    fn level_in(&self, db: &DbPool, schema: &str, pass: Pass) -> Result<Option<Level>> {
        repo::level_in(db, schema, &self.user_id, pass == Pass::Administer)
    }

    fn may(&self, db: &DbPool, input: &Input) -> Result<bool> {
        let (Some(needs), Some(pass)) = (input.action.needs(), (self.passes)()) else {
            return Ok(false);
        };
        let mut let_into = Vec::new();
        for need in needs {
            let (schema, table, level) = match need {
                Need::Schema(schema) => (schema, None, Level::View),
                Need::Read { schema, table } => (schema, Some(table), Level::View),
                Need::Change { schema, table } => (schema, Some(table), Level::Edit),
            };
            if self.level_in(db, schema, pass)? < Some(level) {
                if !input.action.filters() {
                    let place = (schema.to_string(), table.unwrap_or_default().to_string());
                    let mut refused = self.refused.lock();
                    let most = refused.entry(place).or_insert(level);
                    *most = level.max(*most);
                }
                return Ok(false);
            }
            let_into.extend(table.map(|t| ((schema.to_string(), t.to_string()), level)));
        }
        if input.action.touches() {
            let mut touched = self.touched.lock();
            for (table, level) in let_into {
                let most = touched.entry(table).or_insert(level);
                *most = level.max(*most);
            }
        }
        Ok(true)
    }

    /// The tables the query was let into, then those it was refused.
    fn used(&self) -> Vec<Used> {
        let one = |refused: bool| {
            move |((schema, table), level): (&(String, String), &Level)| Used {
                schema: schema.clone(),
                table: table.clone(),
                changed: *level > Level::View,
                refused,
            }
        };
        let touched = self.touched.lock();
        let refused = self.refused.lock();
        let let_in = touched.iter().map(one(false));
        let_in.chain(refused.iter().map(one(true))).collect()
    }

    /// Everything the query was let into is still allowed.
    fn still(&self, db: &DbPool) -> Result<bool> {
        let Some(pass) = (self.passes)() else {
            return Ok(false);
        };
        let touched = self.touched.lock().clone();
        let mut schemas: BTreeMap<String, Level> = BTreeMap::new();
        for ((schema, _), level) in touched {
            let most = schemas.entry(schema).or_insert(level);
            *most = level.max(*most);
        }
        for (schema, level) in schemas {
            if self.level_in(db, &schema, pass)? < Some(level) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the query goes on. Asked while it runs.
    fn goes_on(&self, db: &DbPool) -> bool {
        if self.asked.lock().elapsed() > SILENCE {
            let _ = self.cause.set(Cause::Silence);
        }
        if self.cause.get().is_some() {
            return false;
        }
        crate::dispatch::run_sync_handler(|| self.still(db)).unwrap_or_else(|e| {
            tracing::warn!("tables: a right was not read: {e:#}");
            false
        })
    }

    fn ended(&self, end: &End) -> Ended {
        let plain = |code| Ended { code, said: None };
        match (self.cause.get(), end) {
            (Some(Cause::Person), End::Rights | End::Left) => plain("stopped"),
            (Some(Cause::SignedOut), End::Rights | End::Left) => plain("signed_out"),
            (Some(Cause::Silence), End::Rights) | (_, End::Left) => plain("left"),
            (_, End::Rights) => plain("rights_lost"),
            (_, End::Whole) => plain("whole"),
            (_, End::Rows) => plain("more_rows"),
            (_, End::Time) => plain("time"),
            (_, End::Broken(e)) => {
                tracing::warn!("tables: a query broke: {e:#}");
                plain("broken")
            }
            (_, End::Failed(e)) => {
                let code = failure(e);
                if code == "failed" {
                    tracing::warn!("tables: {}: {}", e.error_name, e.message);
                }
                let said = (code == "wrong").then(|| e.message.clone());
                Ended { code, said }
            }
        }
    }
}

/// The words of Trino about anything but the query itself are for the log: they
/// may have addresses in them.
fn failure(e: &trino::Failure) -> &'static str {
    match (e.error_name.as_str(), e.error_type.as_str()) {
        ("PERMISSION_DENIED", _) => "no_right",
        ("EXCEEDED_TIME_LIMIT", _) => "time",
        (name, _) if name.contains("MEMORY") => "memory",
        // The store is full or gone; the table is as before the query.
        (name, _) if name.contains("WRITER") => "not_written",
        ("SERVER_STARTING_UP" | "SERVER_SHUTTING_DOWN", _) => "broken",
        (_, "USER_ERROR") => "wrong",
        _ => "failed",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the person has as many queries running as one may")]
pub struct TooMany;

/// Nobody may ask what could not be written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the journal of queries cannot be written")]
pub struct NotWritten;

/// Who asks.
pub struct Person {
    pub user_id: String,
    pub passes: Passes,
    /// The answer goes to a CSV file.
    pub csv: bool,
}

/// Starts a query and returns its number. `signed_out` ends when the sign-in
/// of the person is over.
pub fn start(
    trino: Arc<Trino>,
    db: DbPool,
    journal: Arc<Journal>,
    person: Person,
    sql: String,
    limits: Limits,
    signed_out: impl Future<Output = ()> + Send + 'static,
) -> Result<String> {
    let (number, trace) = trino::new_numbers()?;
    let who = Asker {
        user: person.user_id.clone(),
        run: number.clone(),
        trace: trace.clone(),
    };
    let (to, pieces) = mpsc::channel(4);
    let (tell, ended) = watch::channel(None);
    let run = Arc::new(Run {
        user_id: person.user_id,
        csv: person.csv,
        passes: person.passes,
        pieces: tokio::sync::Mutex::new(pieces),
        touched: Mutex::default(),
        refused: Mutex::default(),
        asked: Mutex::new(Instant::now()),
        cause: OnceLock::new(),
        ended,
    });
    with_runs(|all| {
        let mine = |r: &&Arc<Run>| r.user_id == run.user_id && r.ended.borrow().is_none();
        if all.values().filter(mine).count() >= AT_ONCE {
            return Err(TooMany);
        }
        all.insert(number.clone(), run.clone());
        Ok(())
    })?;
    let mut entry = Entry {
        time_ms: chrono::Utc::now().timestamp_millis(),
        id: number.clone(),
        query: None,
        trace,
        user_id: run.user_id.clone(),
        tables: Vec::new(),
        rows: 0,
        duration_ms: 0,
        outcome: RUNNING.to_string(),
        source: None,
    };
    if let Err(e) = crate::dispatch::run_sync_handler(|| journal.put(&entry)) {
        with_runs(|all| all.remove(&number));
        return Err(e.context(NotWritten));
    }
    let key = number.clone();
    tokio::spawn(async move {
        let began = Instant::now();
        let goes_on = || run.goes_on(&db);
        let work = runs::run(&trino, &who, &sql, &limits, goes_on, &to);
        let told = tokio::select! {
            told = work => told,
            never = left_word(&run, signed_out) => match never {},
        };
        let ended = run.ended(&told.end);
        entry.query = told.query;
        entry.tables = run.used();
        entry.rows = told.rows;
        entry.duration_ms = began.elapsed().as_millis() as u64;
        entry.outcome = ended.code.to_string();
        if let Err(e) = crate::dispatch::run_sync_handler(|| journal.put(&entry)) {
            tracing::error!("tables: the end of a query was not written down: {e:#}");
        }
        tell.send_replace(Some(ended));
        drop(to);
        tokio::time::sleep(KEPT).await;
        with_runs(|all| all.remove(&key));
    });
    Ok(number)
}

/// Never ends itself: the query sees the word it leaves, and is stopped.
async fn left_word(run: &Run, signed_out: impl Future<Output = ()>) -> Infallible {
    signed_out.await;
    let _ = run.cause.set(Cause::SignedOut);
    std::future::pending().await
}

fn mine(number: &str, user_id: &str) -> Option<Arc<Run>> {
    with_runs(|all| all.get(number).cloned()).filter(|r| r.user_id == user_id)
}

/// The next part of an answer, and whether it goes to a CSV file. `None`: the
/// person has no such query.
pub async fn part(number: &str, user_id: &str) -> Option<(Part, bool)> {
    let run = mine(number, user_id)?;
    *run.asked.lock() = Instant::now();
    let mut part = Part::default();
    {
        let mut pieces = run.pieces.lock().await;
        let mut next = tokio::time::timeout(PART_WAITS, pieces.recv()).await;
        loop {
            match next {
                Ok(Some(Piece::Columns(columns))) => part.columns = Some(columns),
                Ok(Some(Piece::Rows(rows))) => part.rows.extend(rows),
                Ok(None) => {
                    part.ended = run.ended.borrow().clone();
                    break;
                }
                Err(_) => break,
            }
            if part.rows.len() >= PART_ROWS {
                break;
            }
            next = match pieces.try_recv() {
                Ok(piece) => Ok(Some(piece)),
                Err(mpsc::error::TryRecvError::Disconnected) => Ok(None),
                Err(mpsc::error::TryRecvError::Empty) => break,
            };
        }
    }
    *run.asked.lock() = Instant::now();
    Some((part, run.csv))
}

/// Stops a query of the person. `false`: they have no such query.
pub fn stop(number: &str, user_id: &str) -> bool {
    let run = mine(number, user_id);
    if let Some(run) = &run {
        let _ = run.cause.set(Cause::Person);
    }
    run.is_some()
}
