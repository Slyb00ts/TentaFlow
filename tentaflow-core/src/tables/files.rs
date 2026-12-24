// =============================================================================
// File: tables/files.rs - the files of the store the tables name.
//
//       A column of files holds where a file is, its version and its SHA-256
//       (`tentaflow_tables::files`). Once a day TentaFlow reads those columns
//       and asks the store about each file: is it there as it was, did
//       another version or a deletion take its place, is it gone. What it
//       found stays in `files.db` of the app, also while the programs are
//       off, and "Czas przechowywania" asks it before a file goes
//       (`s3::platform`).
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tentaflow_s3::store::states::VersionState;
use tentaflow_tables::catalog::Kind;
use tentaflow_tables::decide::{reads_only, Input};
use tentaflow_tables::files::{self as named_files, Named, MOST};
use tentaflow_tables::issuer::CHECKER;
use tentaflow_tables::service::Service;
use tentaflow_tables::trino::{self, Asker};

use crate::db::repository::s3 as store_repo;
use crate::db::repository::tables_collections as records;
use crate::db::DbPool;

/// In the directory of the app.
pub const FILES: &str = "files.db";
/// How often the files are checked, and how long after a start the first
/// time.
const EVERY: Duration = Duration::from_secs(24 * 3600);
const FIRST: Duration = Duration::from_secs(15 * 60);
/// So many files of a bucket are asked about at once.
const ASKED_AT_ONCE: usize = 500;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS named (
    schema TEXT NOT NULL,
    tab TEXT NOT NULL,
    col TEXT NOT NULL,
    store TEXT NOT NULL,
    bucket TEXT NOT NULL,
    key TEXT NOT NULL,
    version TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    state TEXT NOT NULL,
    since_ms INTEGER NOT NULL,
    checked_ms INTEGER NOT NULL,
    PRIMARY KEY (schema, tab, col, store, bucket, key, version)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS named_at ON named (store, bucket, key);
CREATE TABLE IF NOT EXISTS checks (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    report TEXT NOT NULL
);
";

const COLUMNS: &str =
    "schema, tab, col, store, bucket, key, version, sha256, state, since_ms, checked_ms";

/// What became of a file a row names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The version named, with the SHA-256 the row says, and still the
    /// latest.
    There,
    /// It reads, but another version or a deletion took its place, or it
    /// does not hold what the row says.
    Changed,
    /// The version named does not read any more.
    Gone,
    /// Its store does not run on this node, or did not answer.
    Unchecked,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::There => "there",
            Self::Changed => "changed",
            Self::Gone => "gone",
            Self::Unchecked => "unchecked",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "there" => Self::There,
            "changed" => Self::Changed,
            "gone" => Self::Gone,
            _ => Self::Unchecked,
        }
    }
}

/// A file a table names, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub schema: String,
    pub table: String,
    pub named: Named,
    pub state: State,
    /// Since when it is in this state, as far as the checks saw.
    pub since_ms: i64,
    pub checked_ms: i64,
}

/// How a check went; the one that runs has no end.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub began_ms: i64,
    pub ended_ms: Option<i64>,
    /// Tables with a column of files, and the files they name.
    pub tables: u64,
    pub files: u64,
    pub changed: u64,
    pub gone: u64,
    pub unchecked: u64,
    /// Tables, or whole schemas, that could not be read.
    pub failed: Vec<Failed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub schema: String,
    /// Empty: none of the schema's tables could be listed.
    pub table: String,
    pub code: String,
}

/// What the store says of a named file: `at` of the version it names (the
/// latest when it names none), `latest` of the file's key.
pub fn state_of(named: &Named, at: Option<&VersionState>, latest: Option<&VersionState>) -> State {
    let Some(at) = at.filter(|v| !v.is_delete_marker) else {
        return State::Gone;
    };
    let differs = match (&named.sha256, &at.sha256) {
        (Some(said), Some(held)) => !said.eq_ignore_ascii_case(held),
        _ => false,
    };
    let latest = latest.is_some_and(|l| l.version_id == at.version_id);
    if differs || !latest {
        State::Changed
    } else {
        State::There
    }
}

/// What became of each file, in their order.
pub async fn states(db: &DbPool, named: &[Named]) -> Vec<State> {
    let mut out = vec![State::Unchecked; named.len()];
    let mut by_bucket: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (i, n) in named.iter().enumerate() {
        let at = (n.store.as_str(), n.bucket.as_str());
        by_bucket.entry(at).or_default().push(i);
    }
    for ((store, bucket), all) in by_bucket {
        let Some(run) = crate::s3::running(store) else {
            continue;
        };
        for part in all.chunks(ASKED_AT_ONCE) {
            let asked = part.iter().flat_map(|&i| {
                let n = &named[i];
                [(n.key.clone(), n.version.clone()), (n.key.clone(), None)]
            });
            match run.engine.version_states(bucket, asked.collect()).await {
                Ok(found) => {
                    for (j, &i) in part.iter().enumerate() {
                        let at = found.get(2 * j).and_then(Option::as_ref);
                        let latest = found.get(2 * j + 1).and_then(Option::as_ref);
                        out[i] = state_of(&named[i], at, latest);
                    }
                }
                // A bucket kept on another node is not this node's to judge.
                Err(tentaflow_s3::Error::NoSuchBucket) if !registered(db, store, bucket) => {
                    for &i in part {
                        out[i] = State::Gone;
                    }
                }
                Err(e) => tracing::warn!(store, bucket, "tables: files not checked: {e}"),
            }
        }
    }
    out
}

fn registered(db: &DbPool, store: &str, bucket: &str) -> bool {
    // When the database does not answer, it may well be.
    store_repo::s3_bucket_get(db, store, bucket).map_or(true, |b| b.is_some())
}

// ---- what the check may read -------------------------------------------------

/// A query of the check: the table and the columns of files it may read.
struct Asked {
    schema: String,
    table: String,
    columns: BTreeSet<String>,
}

static ASKED: Mutex<BTreeMap<String, Asked>> = Mutex::new(BTreeMap::new());

/// Trino's question about a query of the check; `None`: it is none.
pub fn decide(input: &Input) -> Option<bool> {
    let identity = &input.context.identity;
    if identity.user != CHECKER {
        return None;
    }
    let asked = ASKED.lock();
    let run = identity.extra_credentials.get("run");
    let query = run.and_then(|r| asked.get(r));
    Some(query.is_some_and(|q| reads_only(&input.action, &q.schema, &q.table, &q.columns)))
}

/// Known to [`decide`] while it lives.
struct Reading(String);

impl Reading {
    fn new(schema: &str, table: &str, columns: &[String]) -> Result<(Self, Asker)> {
        let (run, trace) = trino::new_numbers()?;
        let asked = Asked {
            schema: schema.to_string(),
            table: table.to_string(),
            columns: columns.iter().cloned().collect(),
        };
        ASKED.lock().insert(run.clone(), asked);
        let asker = Asker {
            user: CHECKER.into(),
            run: run.clone(),
            trace,
        };
        Ok((Self(run), asker))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        ASKED.lock().remove(&self.0);
    }
}

// ---- the check ------------------------------------------------------------------

static CHECKING: AtomicBool = AtomicBool::new(false);
static DAILY: AtomicBool = AtomicBool::new(false);

/// A check runs now.
pub fn checking() -> bool {
    CHECKING.load(Ordering::SeqCst)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Checks every file every table names. `None`: a check runs already.
pub async fn check(db: &DbPool, service: &Service, files: &Files) -> Result<Option<Check>> {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return Ok(None);
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            CHECKING.store(false, Ordering::SeqCst);
        }
    }
    let _done = Done;
    let mut check = Check {
        began_ms: now_ms(),
        ..Default::default()
    };
    files.checked(&check)?;
    let mut seen = BTreeSet::new();
    let mut unlisted = BTreeSet::new();
    for c in records::collections(db)? {
        let names = match service.catalog.names(&c.schema).await {
            Ok(names) => names,
            Err(e) => {
                tracing::warn!(schema = %c.schema, "tables: no tables to check: {e:#}");
                check.failed.push(Failed {
                    schema: c.schema.clone(),
                    table: String::new(),
                    code: "catalog".into(),
                });
                unlisted.insert(c.schema);
                continue;
            }
        };
        for table in names {
            seen.insert((c.schema.clone(), table.clone()));
            match one_table(db, service, files, &c.schema, &table).await {
                Ok(None) => {}
                Ok(Some(states)) => {
                    check.tables += 1;
                    check.files += states.len() as u64;
                    for s in states {
                        match s {
                            State::There => {}
                            State::Changed => check.changed += 1,
                            State::Gone => check.gone += 1,
                            State::Unchecked => check.unchecked += 1,
                        }
                    }
                }
                Err(code) => check.failed.push(Failed {
                    schema: c.schema.clone(),
                    table,
                    code: code.into(),
                }),
            }
        }
    }
    let kept = |schema: &str, table: &str| {
        unlisted.contains(schema) || seen.contains(&(schema.to_string(), table.to_string()))
    };
    files.forget_others(kept)?;
    check.ended_ms = Some(now_ms());
    files.checked(&check)?;
    Ok(Some(check))
}

/// The states of the files one table names; `None`: it has no column of
/// files. What a table that could not be read named stays as it was.
async fn one_table(
    db: &DbPool,
    service: &Service,
    files: &Files,
    schema: &str,
    table: &str,
) -> Result<Option<Vec<State>>, &'static str> {
    let told = service.catalog.describe(schema, table).await;
    let told = told.map_err(|_| "catalog")?;
    let of_files = told.columns.iter().filter(|c| c.kind == Kind::File);
    let columns: Vec<String> = of_files.map(|c| c.name.clone()).collect();
    if columns.is_empty() {
        files
            .table_checked(schema, table, &[], now_ms())
            .map_err(|_| "files")?;
        return Ok(None);
    }
    let (reading, asker) = Reading::new(schema, table, &columns).map_err(|_| "random")?;
    let sql = named_files::query(schema, table, &columns);
    let rows = service.trino.all(&asker, &sql).await;
    drop(reading);
    let rows = rows.map_err(|e| {
        tracing::warn!(schema, table, "tables: the files were not read: {e:#}");
        "queries"
    })?;
    if rows.len() > MOST {
        return Err("too_many_files");
    }
    let named = named_files::read(&rows);
    let states = states(db, &named).await;
    let found: Vec<(Named, State)> = named.into_iter().zip(states.iter().copied()).collect();
    files
        .table_checked(schema, table, &found, now_ms())
        .map_err(|_| "files")?;
    Ok(Some(states))
}

/// Checks the files a while after the start, then once a day, as long as the
/// programs work.
pub fn every_day(db: DbPool) {
    if DAILY.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let mut wait = FIRST;
        loop {
            tokio::time::sleep(wait).await;
            wait = FIRST;
            let Some(service) = super::running().filter(|s| s.status().works) else {
                continue;
            };
            let files = match super::files(&db) {
                Ok(Some(files)) => files,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!("tables: the list of files does not open: {e:#}");
                    continue;
                }
            };
            wait = EVERY;
            if let Err(e) = check(&db, &service, &files).await {
                tracing::warn!("tables: the files were not checked: {e:#}");
            }
        }
    });
}

/// Of these files of a bucket, those a table names, each with the first such
/// table as a person knows it: the name of its collection, then its own.
pub fn named_in(
    db: &DbPool,
    store: &str,
    bucket: &str,
    keys: &[String],
) -> Result<HashMap<String, String>> {
    let Some(files) = super::files(db)? else {
        return Ok(HashMap::new());
    };
    let held = files.holders(store, bucket, keys)?;
    if held.is_empty() {
        return Ok(HashMap::new());
    }
    let called: HashMap<String, String> = records::collections(db)?
        .into_iter()
        .map(|c| (c.schema, c.name))
        .collect();
    let named = held.into_iter().map(|(key, (schema, table))| {
        let collection = called.get(&schema).unwrap_or(&schema);
        (key, format!("{collection}: {table}"))
    });
    Ok(named.collect())
}

// ---- the file ---------------------------------------------------------------------

pub struct Files {
    file: Mutex<Connection>,
}

impl Files {
    pub fn open(path: &Path) -> Result<Self> {
        let file = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        file.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
        )?;
        file.execute_batch(SCHEMA)?;
        Ok(Self {
            file: Mutex::new(file),
        })
    }

    /// What a table names now, in place of what it named.
    pub fn table_checked(
        &self,
        schema: &str,
        table: &str,
        found: &[(Named, State)],
        now: i64,
    ) -> Result<()> {
        let mut file = self.file.lock();
        let tx = file.transaction()?;
        let mut before: HashMap<[String; 5], (String, i64)> = HashMap::new();
        {
            let mut st = tx.prepare(
                "SELECT col, store, bucket, key, version, state, since_ms FROM named \
                 WHERE schema = ?1 AND tab = ?2",
            )?;
            let mut rows = st.query(params![schema, table])?;
            while let Some(r) = rows.next()? {
                let at = [r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?];
                before.insert(at, (r.get(5)?, r.get(6)?));
            }
        }
        tx.execute(
            "DELETE FROM named WHERE schema = ?1 AND tab = ?2",
            params![schema, table],
        )?;
        {
            let mut st = tx.prepare(&format!(
                "INSERT OR REPLACE INTO named ({COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
            ))?;
            for (n, state) in found {
                let version = n.version.clone().unwrap_or_default();
                let at = [
                    n.column.clone(),
                    n.store.clone(),
                    n.bucket.clone(),
                    n.key.clone(),
                    version.clone(),
                ];
                let since = match before.get(&at) {
                    Some((was, since)) if was == state.as_str() => *since,
                    _ => now,
                };
                st.execute(params![
                    schema,
                    table,
                    n.column,
                    n.store,
                    n.bucket,
                    n.key,
                    version,
                    n.sha256.clone().unwrap_or_default(),
                    state.as_str(),
                    since,
                    now,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets the tables that are not `kept`: dropped, or of a collection
    /// that is gone.
    pub fn forget_others(&self, kept: impl Fn(&str, &str) -> bool) -> Result<()> {
        let mut file = self.file.lock();
        let tx = file.transaction()?;
        let tables: Vec<(String, String)> = {
            let mut st = tx.prepare("SELECT DISTINCT schema, tab FROM named")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (schema, table) in tables.iter().filter(|(s, t)| !kept(s, t)) {
            tx.execute(
                "DELETE FROM named WHERE schema = ?1 AND tab = ?2",
                params![schema, table],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn checked(&self, check: &Check) -> Result<()> {
        self.file.lock().execute(
            "INSERT INTO checks (id, report) VALUES (1, ?1) \
             ON CONFLICT (id) DO UPDATE SET report = excluded.report",
            [serde_json::to_string(check)?],
        )?;
        Ok(())
    }

    /// The check that runs, or the last one.
    pub fn last(&self) -> Result<Option<Check>> {
        let file = self.file.lock();
        let report: Option<String> = file
            .query_row("SELECT report FROM checks WHERE id = 1", [], |r| r.get(0))
            .optional()?;
        Ok(report.and_then(|r| serde_json::from_str(&r).ok()))
    }

    /// What the tables of these schemas name, at most `most`: those not
    /// there as they were first, then, when `all`, the others.
    pub fn of(&self, schemas: &[String], all: bool, most: usize) -> Result<Vec<Use>> {
        let file = self.file.lock();
        let mut st = file.prepare(&format!(
            "SELECT {COLUMNS} FROM named WHERE schema = ?1 AND (?2 OR state <> 'there') \
             ORDER BY state = 'there', tab, col, key, version LIMIT ?3"
        ))?;
        let mut out = Vec::new();
        for schema in schemas {
            let left = most.saturating_sub(out.len());
            let rows = st.query_map(params![schema, all, left as i64], use_of)?;
            out.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        out.sort_by_key(|u| u.state == State::There);
        Ok(out)
    }

    /// The tables that name this file, in any of its versions.
    pub fn naming(&self, store: &str, bucket: &str, key: &str) -> Result<Vec<Use>> {
        let file = self.file.lock();
        let mut st = file.prepare(&format!(
            "SELECT {COLUMNS} FROM named WHERE store = ?1 AND bucket = ?2 AND key = ?3 \
             ORDER BY schema, tab, col, version"
        ))?;
        let rows = st.query_map(params![store, bucket, key], use_of)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Of these files of a bucket, those a table names, each with the first
    /// such table: its schema and its name.
    pub fn holders(
        &self,
        store: &str,
        bucket: &str,
        keys: &[String],
    ) -> Result<HashMap<String, (String, String)>> {
        let file = self.file.lock();
        let mut st = file.prepare_cached(
            "SELECT schema, tab FROM named WHERE store = ?1 AND bucket = ?2 AND key = ?3 \
             ORDER BY schema, tab LIMIT 1",
        )?;
        let mut held = HashMap::new();
        for key in keys {
            let found = st
                .query_row(params![store, bucket, key], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some(table) = found {
                held.insert(key.clone(), table);
            }
        }
        Ok(held)
    }
}

fn use_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Use> {
    let text = |at: usize| -> rusqlite::Result<Option<String>> {
        let t: String = r.get(at)?;
        Ok((!t.is_empty()).then_some(t))
    };
    Ok(Use {
        schema: r.get(0)?,
        table: r.get(1)?,
        named: Named {
            column: r.get(2)?,
            store: r.get(3)?,
            bucket: r.get(4)?,
            key: r.get(5)?,
            version: text(6)?,
            sha256: text(7)?,
        },
        state: State::parse(&r.get::<_, String>(8)?),
        since_ms: r.get(9)?,
        checked_ms: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(column: &str, key: &str, version: Option<&str>, sha256: Option<&str>) -> Named {
        Named {
            column: column.into(),
            store: "s3-1".into(),
            bucket: "badania".into(),
            key: key.into(),
            version: version.map(str::to_string),
            sha256: sha256.map(str::to_string),
        }
    }

    fn version(id: &str, latest: bool, marker: bool, sha256: Option<&str>) -> VersionState {
        VersionState {
            version_id: id.into(),
            is_latest: latest,
            is_delete_marker: marker,
            sha256: sha256.map(str::to_string),
            ..Default::default()
        }
    }

    /// A file is there while the version named is the latest and holds what
    /// the row says; changed when another version or a deletion took its
    /// place; gone when the version does not read any more.
    #[test]
    fn a_file_is_there_changed_or_gone_by_what_the_store_says() {
        let v1 = version("v1", false, false, Some("aa"));
        let v2 = version("v2", true, false, Some("bb"));
        let deleted = version("d", true, true, None);
        let unsummed = version("v3", true, false, None);
        let file = |v: Option<&str>, sha: Option<&str>| named("skan", "a.dcm", v, sha);
        for (n, at, latest, state) in [
            (
                file(Some("v2"), Some("BB")),
                Some(&v2),
                Some(&v2),
                State::There,
            ),
            (file(None, None), Some(&v2), Some(&v2), State::There),
            (
                file(Some("v3"), Some("cc")),
                Some(&unsummed),
                Some(&unsummed),
                State::There,
            ),
            (
                file(Some("v1"), Some("aa")),
                Some(&v1),
                Some(&v2),
                State::Changed,
            ),
            (
                file(Some("v2"), Some("cc")),
                Some(&v2),
                Some(&v2),
                State::Changed,
            ),
            (
                file(Some("v2"), Some("bb")),
                Some(&v2),
                Some(&deleted),
                State::Changed,
            ),
            (
                file(Some("v2"), Some("bb")),
                Some(&v2),
                None,
                State::Changed,
            ),
            (file(Some("v0"), Some("aa")), None, Some(&v2), State::Gone),
            (
                file(None, None),
                Some(&deleted),
                Some(&deleted),
                State::Gone,
            ),
            (file(None, None), None, None, State::Gone),
        ] {
            assert_eq!(state_of(&n, at, latest), state, "{n:?}");
        }
    }

    fn opened() -> (Files, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Files::open(&dir.path().join(FILES)).unwrap(), dir)
    }

    /// A check puts what a table names now in place of what it named, and
    /// keeps since when each file is as it is.
    #[test]
    fn what_a_table_names_takes_the_place_of_what_it_named() {
        let (files, _dir) = opened();
        let kolano = named("skan", "RTG/kolano.dcm", Some("v1"), Some("aa"));
        let bark = named("skan", "RTG/bark.dcm", None, None);
        let opis = named("opis", "RTG/kolano.txt", Some("v7"), None);
        let first = [(kolano.clone(), State::There), (bark.clone(), State::There)];
        files
            .table_checked("onkologia", "badania", &first, 100)
            .unwrap();
        files
            .table_checked("kardiologia", "ekg", &[(opis.clone(), State::Gone)], 100)
            .unwrap();
        let later = [(kolano.clone(), State::There), (bark.clone(), State::Gone)];
        files
            .table_checked("onkologia", "badania", &later, 200)
            .unwrap();

        let schemas = ["onkologia".to_string()];
        let told = files.of(&schemas, true, 10).unwrap();
        let seen: Vec<_> = told
            .iter()
            .map(|u| (u.named.key.as_str(), u.state, u.since_ms, u.checked_ms))
            .collect();
        assert_eq!(
            seen,
            [
                ("RTG/bark.dcm", State::Gone, 200, 200),
                ("RTG/kolano.dcm", State::There, 100, 200),
            ],
            "the files in trouble first"
        );
        assert_eq!(told[1].named, kolano);
        assert_eq!(told[0].named, bark, "no version and no sum stay none");
        let trouble = files.of(&schemas, false, 10).unwrap();
        assert_eq!(trouble.len(), 1);
        assert_eq!(files.of(&schemas, true, 1).unwrap().len(), 1);

        let naming = files.naming("s3-1", "badania", "RTG/kolano.txt").unwrap();
        assert_eq!(
            (naming[0].schema.as_str(), naming[0].table.as_str()),
            ("kardiologia", "ekg")
        );
        let keys = ["RTG/kolano.dcm", "RTG/kolano.txt", "RTG/inne.dcm"].map(str::to_string);
        let held = files.holders("s3-1", "badania", &keys).unwrap();
        assert_eq!(held.len(), 2);
        assert_eq!(
            held["RTG/kolano.dcm"],
            ("onkologia".into(), "badania".into())
        );
        assert!(files.holders("s3-2", "badania", &keys).unwrap().is_empty());

        files
            .table_checked("onkologia", "badania", &[], 300)
            .unwrap();
        assert!(files.of(&schemas, true, 10).unwrap().is_empty());
        files
            .forget_others(|schema, _| schema != "kardiologia")
            .unwrap();
        assert!(files.holders("s3-1", "badania", &keys).unwrap().is_empty());

        assert_eq!(files.last().unwrap(), None);
        let check = Check {
            began_ms: 1,
            ended_ms: Some(2),
            tables: 1,
            files: 2,
            gone: 1,
            failed: vec![Failed {
                schema: "kardiologia".into(),
                table: "ekg".into(),
                code: "queries".into(),
            }],
            ..Default::default()
        };
        files.checked(&check).unwrap();
        assert_eq!(files.last().unwrap(), Some(check));
    }

    /// Trino may run a query of the check only as the check, only while it
    /// runs, and only on the columns of files of its table.
    #[test]
    fn a_query_of_the_check_reads_its_columns_while_it_runs() {
        let input = |user: &str, run: &str, columns: &str| {
            let text = format!(
                r#"{{"context":{{"identity":{{"user":"{user}","extraCredentials":{{"run":"{run}"}}}}}},
                "action":{{"operation":"SelectFromColumns","resource":{{"table":{{
                "catalogName":"dane","schemaName":"onkologia","tableName":"badania",
                "columns":[{columns}]}}}}}}}}"#
            );
            serde_json::from_str::<tentaflow_tables::decide::Question>(&text)
                .unwrap()
                .input
        };
        let columns = ["skan".to_string()];
        let (reading, asker) = Reading::new("onkologia", "badania", &columns).unwrap();
        assert_eq!(asker.user, CHECKER);
        let run = asker.run.clone();
        assert_eq!(decide(&input(CHECKER, &run, r#""skan""#)), Some(true));
        assert_eq!(decide(&input(CHECKER, &run, r#""pesel""#)), Some(false));
        assert_eq!(decide(&input(CHECKER, "inny", r#""skan""#)), Some(false));
        assert_eq!(decide(&input("ewa", &run, r#""skan""#)), None);
        drop(reading);
        assert_eq!(decide(&input(CHECKER, &run, r#""skan""#)), Some(false));
    }
}
