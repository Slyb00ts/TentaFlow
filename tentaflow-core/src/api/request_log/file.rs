// =============================================================================
// File: api/request_log/file.rs - the file a node writes its requests to
//
// A request is put in a queue and written in the background with the others of
// the same second, so no answer waits for the disk. When the queue is full the
// request is served all the same and counted as lost: the count is kept in the
// file and shown to the administrator. While the disk takes nothing, what was
// already taken from the queue waits.
// =============================================================================

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, TransactionBehavior};

use super::plan::{Arg, Sql, COLUMNS};
use super::{Row, TooLong};

pub const FILE_NAME: &str = "api-requests.db";

/// Requests that wait to be written.
const QUEUE: usize = 50_000;
/// What comes within this long is written at once.
const GATHERS: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1_000 });
const BATCH: usize = 5_000;
/// How often the old requests are deleted, and how soon again while there are more.
const CLEANS: Duration = Duration::from_secs(3600);
const CLEANS_ON: Duration = Duration::from_millis(200);
const CLEANS_AT_ONCE: usize = 20_000;
/// A disk that takes nothing is asked again after this long.
const TRIES_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 5_000 });
/// How long a reader waits for the newest requests to be written.
const NEWEST_WITHIN: Duration = Duration::from_secs(5);
/// How long one question may walk through the file.
const WALKS_FOR: Duration = Duration::from_secs(8);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS api_requests (
    time_ms     INTEGER NOT NULL,
    id          TEXT NOT NULL,
    method      TEXT NOT NULL,
    route       TEXT NOT NULL,
    path        TEXT NOT NULL,
    status      INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    ip          TEXT,
    user_id     TEXT,
    key_name    TEXT,
    PRIMARY KEY (time_ms, id)
) WITHOUT ROWID;
-- `rows`: how many requests there are; `lost`: how many were not written,
-- `lost_since_ms` and `lost_last_ms`: when the first and the last of them came.
CREATE TABLE IF NOT EXISTS numbers (name TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
";

enum Msg {
    Row(Box<Row>),
    Flush(mpsc::Sender<()>),
}

#[derive(Debug, Clone, Copy, Default)]
struct Lost {
    count: u64,
    since_ms: i64,
    last_ms: i64,
}

/// What the file holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub rows: u64,
    pub bytes: u64,
    pub lost: u64,
    pub lost_since_ms: Option<i64>,
}

pub struct RequestFile {
    path: PathBuf,
    queue: SyncSender<Msg>,
    lost: Arc<Mutex<Lost>>,
}

impl RequestFile {
    /// `cutoff_ms` says what is old enough to be deleted; `None` = not known now.
    pub fn open(
        path: PathBuf,
        cutoff_ms: impl Fn() -> Option<i64> + Send + 'static,
    ) -> Result<Self> {
        Self::with_queue(QUEUE, path, cutoff_ms)
    }

    pub(super) fn with_queue(
        room: usize,
        path: PathBuf,
        cutoff_ms: impl Fn() -> Option<i64> + Send + 'static,
    ) -> Result<Self> {
        let (queue, waiting) = mpsc::sync_channel(room);
        let lost = Arc::new(Mutex::new(Lost::default()));
        let writer = Writer {
            path: path.clone(),
            conn: None,
            lost: lost.clone(),
        };
        std::thread::Builder::new()
            .name("api-requests".into())
            .spawn(move || writer.run(&waiting, cutoff_ms))
            .context("the thread that writes the requests")?;
        Ok(Self { path, queue, lost })
    }

    /// Never waits.
    pub fn put(&self, row: Row) {
        let at = row.time_ms;
        if self.queue.try_send(Msg::Row(Box::new(row))).is_err() {
            let mut lost = self.lost.lock();
            if lost.count == 0 {
                lost.since_ms = at;
            }
            lost.count += 1;
            lost.last_ms = at;
        }
    }

    /// Waits, not for long, until the requests put so far are in the file.
    pub fn flush(&self) {
        let (done, written) = mpsc::channel();
        // A queue that is full now holds newer requests than the page needs.
        if self.queue.try_send(Msg::Flush(done)).is_ok() {
            let _ = written.recv_timeout(NEWEST_WITHIN);
        }
    }

    pub fn page(&self, sql: &Sql) -> Result<Vec<Row>> {
        self.read(|conn| {
            let mut query = conn.prepare(&sql.text)?;
            let rows = query.query_map(params_from_iter(bound(sql)), row_of)?;
            rows.collect()
        })
    }

    pub fn count(&self, sql: &Sql) -> Result<u64> {
        self.read(|conn| {
            conn.query_row(&sql.text, params_from_iter(bound(sql)), |row| {
                row.get::<_, i64>(0)
            })
        })
        .map(|count| count.max(0) as u64)
    }

    pub fn totals(&self) -> Result<Totals> {
        let unwritten = *self.lost.lock();
        let mut totals = self.read(|conn| {
            let number = |name: &str| number(conn, name).map(|n| n.unwrap_or(0));
            let pragma = |name: &str| {
                conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0))
            };
            let pages = pragma("page_count")? - pragma("freelist_count")?;
            Ok(Totals {
                rows: number("rows")?.max(0) as u64,
                bytes: (pages * pragma("page_size")?).max(0) as u64,
                lost: number("lost")?.max(0) as u64,
                lost_since_ms: self::number(conn, "lost_since_ms")?,
            })
        })?;
        if unwritten.count > 0 {
            totals.lost += unwritten.count;
            totals.lost_since_ms.get_or_insert(unwritten.since_ms);
        }
        Ok(totals)
    }

    /// The oldest requests, to be moved to the database.
    pub fn oldest(&self, limit: usize) -> Result<Vec<Row>> {
        let text = format!("SELECT {COLUMNS} FROM api_requests ORDER BY time_ms, id LIMIT $1");
        self.page(&Sql {
            text,
            args: vec![Arg::Int(limit as i64)],
        })
    }

    /// Takes away requests the database has by now.
    pub fn moved(&self, rows: &[Row]) -> Result<()> {
        let mut conn = connect(&self.path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gone = 0;
        {
            let mut take = tx.prepare("DELETE FROM api_requests WHERE time_ms = ?1 AND id = ?2")?;
            for row in rows {
                gone += take.execute(params![row.time_ms, row.id])? as i64;
            }
        }
        add(&tx, "rows", -gone)?;
        tx.commit()?;
        Ok(())
    }

    /// A connection of its own for every question, which ends when it takes
    /// too long.
    fn read<T>(&self, ask: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = connect(&self.path)?;
        let until = Instant::now() + WALKS_FOR;
        conn.progress_handler(10_000, Some(move || Instant::now() > until))?;
        ask(&conn).map_err(|e| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::OperationInterrupted) => TooLong.into(),
            _ => e.into(),
        })
    }
}

fn bound(sql: &Sql) -> Vec<rusqlite::types::Value> {
    let value = |arg: &Arg| match arg {
        Arg::Int(n) => (*n).into(),
        Arg::Text(text) => text.clone().into(),
    };
    sql.args.iter().map(value).collect()
}

fn row_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        time_ms: row.get(0)?,
        id: row.get(1)?,
        method: row.get(2)?,
        route: row.get(3)?,
        path: row.get(4)?,
        status: row.get(5)?,
        duration_ms: row.get(6)?,
        ip: row.get(7)?,
        user_id: row.get(8)?,
        key_name: row.get(9)?,
    })
}

pub(crate) fn connect(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
    )?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

fn number(conn: &Connection, name: &str) -> rusqlite::Result<Option<i64>> {
    let sql = "SELECT value FROM numbers WHERE name = ?1";
    conn.query_row(sql, [name], |row| row.get(0)).optional()
}

fn add(conn: &Connection, name: &str, by: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO numbers (name, value) VALUES (?1, ?2) \
         ON CONFLICT (name) DO UPDATE SET value = value + excluded.value",
        params![name, by],
    )?;
    Ok(())
}

struct Writer {
    path: PathBuf,
    conn: Option<Connection>,
    lost: Arc<Mutex<Lost>>,
}

impl Writer {
    fn run(mut self, queue: &Receiver<Msg>, cutoff_ms: impl Fn() -> Option<i64>) {
        let mut clean_at = Instant::now();
        loop {
            let idle = clean_at.saturating_duration_since(Instant::now());
            let (rows, waits, over) = next_batch(queue, idle);
            while let Err(e) = self.keep(&rows) {
                tracing::warn!("requests to the API are not written, trying again: {e:#}");
                self.conn = None;
                if over {
                    return;
                }
                std::thread::sleep(TRIES_AGAIN);
            }
            if let Some(done) = waits {
                let _ = done.send(());
            }
            if over {
                return;
            }
            if Instant::now() >= clean_at {
                let more = cutoff_ms().map_or(Ok(false), |cutoff| self.clean(cutoff));
                clean_at = Instant::now()
                    + match more {
                        Ok(true) => CLEANS_ON,
                        Ok(false) => CLEANS,
                        Err(e) => {
                            tracing::warn!("old requests to the API were not deleted: {e:#}");
                            CLEANS
                        }
                    };
            }
        }
    }

    fn conn(&mut self) -> Result<&mut Connection> {
        if self.conn.is_none() {
            self.conn = Some(connect(&self.path)?);
        }
        Ok(self.conn.as_mut().expect("opened above"))
    }

    fn keep(&mut self, rows: &[Row]) -> Result<()> {
        let lost = *self.lost.lock();
        if rows.is_empty() && lost.count == 0 {
            return Ok(());
        }
        let tx = self
            .conn()?
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut put = tx.prepare_cached(&format!(
                "INSERT INTO api_requests ({COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
            ))?;
            for row in rows {
                put.execute(params![
                    row.time_ms,
                    row.id,
                    row.method,
                    row.route,
                    row.path,
                    row.status,
                    row.duration_ms,
                    row.ip,
                    row.user_id,
                    row.key_name
                ])?;
            }
        }
        add(&tx, "rows", rows.len() as i64)?;
        if lost.count > 0 {
            add(&tx, "lost", lost.count as i64)?;
            tx.execute(
                "INSERT OR IGNORE INTO numbers (name, value) VALUES ('lost_since_ms', ?1)",
                [lost.since_ms],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO numbers (name, value) VALUES ('lost_last_ms', ?1)",
                [lost.last_ms],
            )?;
        }
        tx.commit()?;
        // More may have been lost since it was looked at.
        self.lost.lock().count -= lost.count;
        Ok(())
    }

    /// Deletes some of the requests before `cutoff_ms`; `true` = there are more.
    /// The count of the lost ones goes when the last of them is that old.
    fn clean(&mut self, cutoff_ms: i64) -> Result<bool> {
        let tx = self
            .conn()?
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let up_to: Option<i64> = tx
            .query_row(
                "SELECT time_ms FROM api_requests WHERE time_ms < ?1 \
                 ORDER BY time_ms LIMIT 1 OFFSET ?2",
                params![cutoff_ms, CLEANS_AT_ONCE as i64],
                |row| row.get(0),
            )
            .optional()?;
        let gone = tx.execute(
            "DELETE FROM api_requests WHERE time_ms <= ?1",
            [up_to.unwrap_or(cutoff_ms - 1)],
        )?;
        add(&tx, "rows", -(gone as i64))?;
        if number(&tx, "lost_last_ms")?.is_some_and(|last| last < cutoff_ms) {
            tx.execute("DELETE FROM numbers WHERE name GLOB 'lost*'", [])?;
        }
        tx.commit()?;
        Ok(up_to.is_some())
    }
}

/// The requests of one write, who waits for it, and whether nobody can send any
/// more. Returns with nothing after `idle`.
fn next_batch(queue: &Receiver<Msg>, idle: Duration) -> (Vec<Row>, Option<mpsc::Sender<()>>, bool) {
    let mut rows = Vec::new();
    let mut until = Instant::now() + idle;
    while rows.len() < BATCH {
        match queue.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Msg::Row(row)) => {
                if rows.is_empty() {
                    until = Instant::now() + GATHERS;
                }
                rows.push(*row);
            }
            Ok(Msg::Flush(done)) => return (rows, Some(done), false),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return (rows, None, true),
        }
    }
    (rows, None, false)
}
