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
    let _ = (named, at, latest);
    State::Unchecked
}

/// What became of each file, in their order.
pub async fn states(db: &DbPool, named: &[Named]) -> Vec<State> {
    let _ = db;
    vec![State::Unchecked; named.len()]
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
    let _ = (input, reads_only, CHECKER);
    None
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
    let _ = (db, service, files, &CHECKING, MOST, now_ms);
    Ok(None)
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
    let _ = (db, &DAILY, EVERY, FIRST);
}

/// Of these files of a bucket, those a table names, each with the first such
/// table as a person knows it: the name of its collection, then its own.
pub fn named_in(
    db: &DbPool,
    store: &str,
    bucket: &str,
    keys: &[String],
) -> Result<HashMap<String, String>> {
    let _ = (db, store, bucket, keys);
    Ok(HashMap::new())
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
        let _ = (schema, table, found, now, COLUMNS);
        Ok(())
    }

    /// Forgets the tables that are not `kept`: dropped, or of a collection
    /// that is gone.
    pub fn forget_others(&self, kept: impl Fn(&str, &str) -> bool) -> Result<()> {
        let _ = kept;
        Ok(())
    }

    pub fn checked(&self, check: &Check) -> Result<()> {
        let _ = check;
        Ok(())
    }

    /// The check that runs, or the last one.
    pub fn last(&self) -> Result<Option<Check>> {
        Ok(None)
    }

    /// What the tables of these schemas name, at most `most`: those not
    /// there as they were first, then, when `all`, the others.
    pub fn of(&self, schemas: &[String], all: bool, most: usize) -> Result<Vec<Use>> {
        let _ = (schemas, all, most);
        Ok(Vec::new())
    }

    /// The tables that name this file, in any of its versions.
    pub fn naming(&self, store: &str, bucket: &str, key: &str) -> Result<Vec<Use>> {
        let _ = (store, bucket, key);
        Ok(Vec::new())
    }

    /// Of these files of a bucket, those a table names, each with the first
    /// such table: its schema and its name.
    pub fn holders(
        &self,
        store: &str,
        bucket: &str,
        keys: &[String],
    ) -> Result<HashMap<String, (String, String)>> {
        let _ = (store, bucket, keys);
        Ok(HashMap::new())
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
