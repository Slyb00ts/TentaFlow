// ===== File: events/db.rs - dedicated SQLite pool + migrations for the event log =====
//
// The timeline lives in `<data>/events.db`, NOT in `tentaflow.db`. The deciding
// argument is not file size: the main database has ONE writer connection and
// every write serialises on it (`db/mod.rs` - `write()` hands out the single
// writer connection from under a `Mutex`). An event log is high-frequency, so
// in the main database it would contend for that lock with settings, flows,
// agents and audit writes. The literal precedent is `code_studio/workspace_db.rs` -
// runtime state of a single node, written constantly, outside the Sync Ledger.
//
// ONE file per node, not per session (§2.2): the browser asks across origins,
// runs and actors, and a per-session file would turn every such question into a
// fan-out over hundreds of databases.
//
// `run_events` therefore cannot enter the Sync Ledger (invariant 4). That is a
// property of WHERE it lives, not a rule someone has to remember: the ledger
// only ever reads tables listed in `sync::core_registry::CORE_SYNC_DESCRIPTORS`
// and it reads every one of them from the MAIN pool, so a table in a different
// file with no descriptor is unreachable to it.
// `no_table_of_the_event_log_is_a_core_sync_table` in `store.rs` pins the half
// that is assertable - no table of this file carries a descriptor. The other
// half is structural: the ledger reads the main pool, and this is another file.
//
// The file gets its own READ POOL for the same reason it got its own file.
// `Db::from_connection` builds a pool of one connection, and `Db::read()`
// without a read pool hands back the WRITER MUTEX - so a browser query would
// serialise against every append and every append behind the browser, worse
// than the main database this log moved out of. `Db::with_read_pool` opens the
// readers WAL already permits; the writer stays single, which is what invariant
// 2's `seq` allocation depends on.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use rusqlite::Connection;
use tracing::info;

use crate::db::DbPool;

/// Global handle to the event-log pool, set once in `init`. Mirrors
/// `project_studio::db` so the writer and the background loops reach the
/// connection without threading a pool through every progress event.
static EVENTS_POOL: OnceLock<DbPool> = OnceLock::new();

/// Returns the event-log pool, or an error if `init` has not run. An error
/// rather than a panic: a missing timeline must never take down the request
/// that was being recorded.
pub fn pool() -> Result<DbPool> {
    EVENTS_POOL
        .get()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("event log database not initialised"))
}

/// Forces a WAL checkpoint (TRUNCATE) so a shutdown does not leave an
/// unflushed `-wal` file. No-op when the pool was never opened, so it is safe
/// to call unconditionally at shutdown.
pub fn checkpoint_wal() -> Result<()> {
    let Some(pool) = EVENTS_POOL.get() else {
        return Ok(());
    };
    let conn = pool
        .write()
        .map_err(|e| anyhow::anyhow!("events pool write: {e}"))?;
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?;
    info!("event log WAL checkpoint done");
    Ok(())
}

/// Opens (creating if absent) the event-log database, applies the pragmas,
/// runs the module migrations and publishes the pool. Idempotent: a second
/// call leaves the original pool in place and returns it.
///
/// The read pool is built AFTER the pragmas and the migrations: its
/// connections open read-only, so they would find no schema - and no WAL
/// journal mode - on a file the writer has not prepared yet.
pub fn init(db_path: &Path) -> Result<DbPool> {
    if let Some(existing) = EVENTS_POOL.get() {
        return Ok(existing.clone());
    }

    info!("opening the event log database: {:?}", db_path);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let conn = Connection::open(db_path)?;
    apply_pragmas(&conn)?;
    run_migrations(&conn)?;

    let pool = Arc::new(crate::db::Db::with_read_pool(conn, db_path)?);
    let _ = EVENTS_POOL.set(pool.clone());
    info!("event log database ready");
    Ok(pool)
}

/// `auto_vacuum` is set FIRST and in its own statement on purpose: SQLite only
/// honours a change of it on a database that still has no tables (otherwise it
/// takes a full `VACUUM`), so batching it after `journal_mode` - or after the
/// migrations - would silently leave the file on `NONE`. Incremental rather
/// than full: retention deletes in bulk and the freed pages are reclaimed by
/// the sweeper's `incremental_vacuum` instead of by a stop-the-world rewrite.
fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA foreign_keys=ON;\
         PRAGMA synchronous=NORMAL;\
         PRAGMA cache_size=-65536;\
         PRAGMA mmap_size=268435456;\
         PRAGMA temp_store=MEMORY;\
         PRAGMA busy_timeout=5000;\
         PRAGMA wal_autocheckpoint=2000;",
    )?;
    Ok(())
}

/// Opens an event-log database at `db_path` WITHOUT publishing it as the
/// process-wide pool. Every test gets its own file this way, and the writer
/// stays a function of the pool it is handed rather than of global state.
///
/// Same shape as [`init`] - pragmas, migrations, then the read pool over the
/// prepared file - so a test exercises the pool production actually runs on.
pub fn open_pool_at(db_path: &Path) -> Result<DbPool> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(db_path)?;
    apply_pragmas(&conn)?;
    run_migrations(&conn)?;
    Ok(Arc::new(crate::db::Db::with_read_pool(conn, db_path)?))
}

/// Versioned migration runner for the event log. Tracks applied versions in
/// `events_schema_version` and applies each pending `(version, sql)` step in
/// its own transaction.
fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS events_schema_version (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )?;

    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM events_schema_version",
        [],
        |row| row.get(0),
    )?;

    for (version, sql) in MIGRATIONS {
        if *version > current {
            info!("event log migration {}", version);
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute(
                "INSERT INTO events_schema_version (version) VALUES (?1)",
                rusqlite::params![version],
            )?;
            tx.commit()?;
        }
    }
    Ok(())
}

const MIGRATIONS: &[(i64, &str)] = &[
    (1, INITIAL_SCHEMA),
    (2, ADDON_AUDIT_OUTBOX),
    (3, BROWSE_ORDER_INDEXES),
];

/// Addon host-call audit rows waiting for `audit_log` (`addon_audit_outbox.rs`).
/// Self-contained like `audit_outbox`: every column `audit_log` needs is here,
/// `created_at` is the time of the call, and `audit_key` (a random UUID, not
/// the row id - a recreated file would reuse ids) is what delivery matches in
/// `audit_log.request_id` to never write a row twice. A delivered row is DELETED rather than
/// marked - this table sees a row per addon query, and the retention sweep
/// never touches it, so a delivered row kept here would only grow the file.
/// `(addon_id, id)` serves the per-addon "is an earlier row still waiting"
/// check of the delivery query.
const ADDON_AUDIT_OUTBOX: &str = "
CREATE TABLE addon_audit_outbox (
  id               INTEGER PRIMARY KEY AUTOINCREMENT,
  audit_key        TEXT    NOT NULL UNIQUE,
  created_at       TEXT    NOT NULL,
  user_id          TEXT,
  addon_id         TEXT    NOT NULL,
  instance_id      TEXT    NOT NULL,
  org_id           TEXT    NOT NULL,
  action           TEXT    NOT NULL,
  resource_type    TEXT,
  resource_id      TEXT,
  result           TEXT    NOT NULL,
  error_message    TEXT,
  risk_class       TEXT    NOT NULL,
  attempts         INTEGER NOT NULL DEFAULT 0,
  last_error       TEXT,
  next_attempt_at  TEXT
);
CREATE INDEX ix_addon_audit_outbox_addon ON addon_audit_outbox(addon_id, id);
";

/// The browser orders by `at_ms DESC, run_id DESC, seq DESC`, and an index that
/// stops at `at_ms` cannot give SQLite that order: on a log of 3.6 million rows
/// it scanned the whole table and sorted it for every page (1.5-5 s, longer on
/// a cold cache). With the full order key in the index a page is a walk of 200
/// entries; with `origin` or `org_id` in front, SQLite merges the per-value
/// ranges of an `IN` list and stops at the limit instead of sorting them.
/// `(org_id, at_ms, ...)` still serves the retention sweep's range delete.
///
/// `ANALYZE` runs unsampled (1.5 s on that log). Without statistics, and with
/// statistics sampled through `analysis_limit`, SQLite took the `org_id` index
/// for `origin = 'api' AND org_id = ?` and walked every row of the organisation
/// looking for its 245 API rows (3 s for an empty page).
const BROWSE_ORDER_INDEXES: &str = "
DROP INDEX ix_run_events_time;
DROP INDEX ix_run_events_origin;
DROP INDEX ix_run_events_org;
CREATE INDEX ix_run_events_time    ON run_events(at_ms, run_id, seq);
CREATE INDEX ix_run_events_origin  ON run_events(origin, at_ms, run_id, seq);
CREATE INDEX ix_run_events_org     ON run_events(org_id, at_ms, run_id, seq);
ANALYZE run_events;
";

/// §2.3, verbatim, plus the audit outbox.
///
/// `PRIMARY KEY (run_id, seq)` is load-bearing and not decoration. Concurrent
/// writers are handled by the IMMEDIATE transaction `store::append` opens -
/// they queue and each allocates its own `seq`. The key catches the other case:
/// a writer that allocated `MAX(seq) + 1` OUTSIDE its transaction writes on a
/// fresh snapshot, which SQLite is happy to accept, and only the constraint
/// stops it from filing a second row at a `seq` that is already taken
/// (invariant 2).
///
/// The outbox deliberately carries NO foreign key to `run_events`. Its row is
/// self-contained - everything `audit_log` needs is in `payload_json` - so the
/// timeline's retention sweep can delete an event without touching an audit
/// obligation that has not been delivered yet. A cascade would let a
/// diagnostic-grade retention term destroy a compliance-grade record; a
/// `RESTRICT` would let one stuck row block the whole sweep. §2.8: the
/// asymmetry is the point - the audit trail may not lose an entry, the
/// timeline may lose its tail.
///
/// `org_id` is NULLABLE by decision. Retention terms are resolved per
/// organisation, so a row that cannot name its tenant cannot be purged on that
/// tenant's term - but a run genuinely started by no tenant exists: camera
/// ingest, the scheduler and internal maintenance carry `FlowRequestMeta.org_id
/// = None`. `NOT NULL` would force those rows to name an organisation they do
/// not belong to, and the only value available would be the default tenant -
/// exactly the fabrication invariant 6 forbids. NULL therefore means "no
/// organisation was minted for this run", and `retention.rs` gives that state
/// its own explicit rule instead of guessing an owner.
///
/// ONE composite index `(org_id, at_ms)` covers both readers of the column: the
/// sweep deletes a range per tenant (`org_id = ? AND at_ms < ?`) and the
/// browser lists a tenant's timeline newest-first. A bare `org_id` index would
/// leave the sweep scanning a whole tenant, and a second index on top of the
/// composite would only duplicate its leading column. Rows with a NULL tenant
/// are indexed too, so the unattributed sweep uses the same index.
const INITIAL_SCHEMA: &str = "
CREATE TABLE run_events (
  run_id           TEXT    NOT NULL,
  seq              INTEGER NOT NULL,
  at_ms            INTEGER NOT NULL,
  kind             TEXT    NOT NULL,
  origin           TEXT    NOT NULL,
  actor_kind       TEXT    NOT NULL,
  actor_id         TEXT,
  actor_user_id    TEXT,
  org_id           TEXT,
  correlation_id   TEXT,
  session_id       TEXT,
  node_id          TEXT,
  call_id          TEXT,
  payload_json     TEXT    NOT NULL,
  idempotency_key  TEXT,
  PRIMARY KEY (run_id, seq)
);
CREATE INDEX ix_run_events_time    ON run_events(at_ms);
CREATE INDEX ix_run_events_origin  ON run_events(origin, at_ms);
CREATE INDEX ix_run_events_actor   ON run_events(actor_id, at_ms);
CREATE INDEX ix_run_events_corr    ON run_events(correlation_id);
CREATE INDEX ix_run_events_org     ON run_events(org_id, at_ms);
CREATE UNIQUE INDEX ux_run_events_idem ON run_events(run_id, idempotency_key)
  WHERE idempotency_key IS NOT NULL;

CREATE TABLE audit_outbox (
  id               INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id           TEXT    NOT NULL,
  seq              INTEGER NOT NULL,
  payload_json     TEXT    NOT NULL,
  created_at       TEXT    NOT NULL,
  attempts         INTEGER NOT NULL DEFAULT 0,
  last_error       TEXT,
  next_attempt_at  TEXT,
  delivered_at     TEXT
);
CREATE INDEX ix_events_audit_outbox_due ON audit_outbox(delivered_at, next_attempt_at, id);
";

#[cfg(test)]
mod tests {
    use crate::events::test_support::events_db;

    /// §2.3 is the contract another track writes SQL against, so it is asserted
    /// against `sqlite_master` - what actually reached the file - and not
    /// against the constant a few lines above.
    #[test]
    fn schema_matches_the_specification() {
        let (_dir, pool) = events_db();
        let conn = pool.read().unwrap();

        let columns: Vec<(String, String, i64)> = {
            let mut stmt = conn.prepare("PRAGMA table_info(run_events)").unwrap();
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        let expected: &[(&str, &str, bool)] = &[
            ("run_id", "TEXT", true),
            ("seq", "INTEGER", true),
            ("at_ms", "INTEGER", true),
            ("kind", "TEXT", true),
            ("origin", "TEXT", true),
            ("actor_kind", "TEXT", true),
            ("actor_id", "TEXT", false),
            ("actor_user_id", "TEXT", false),
            // NULLABLE on purpose: a system-triggered run has no tenant, and
            // naming one anyway would be an invented owner (invariant 6).
            ("org_id", "TEXT", false),
            ("correlation_id", "TEXT", false),
            ("session_id", "TEXT", false),
            ("node_id", "TEXT", false),
            ("call_id", "TEXT", false),
            ("payload_json", "TEXT", true),
            ("idempotency_key", "TEXT", false),
        ];
        assert_eq!(
            columns.len(),
            expected.len(),
            "run_events has {} columns, §2.3 lists {}: {columns:?}",
            columns.len(),
            expected.len()
        );
        for (actual, (name, ty, not_null)) in columns.iter().zip(expected) {
            assert_eq!(&actual.0, name, "column order changed: {columns:?}");
            assert_eq!(&actual.1, ty, "column {name} has the wrong type");
            assert_eq!(
                actual.2 != 0,
                *not_null,
                "column {name} has the wrong nullability"
            );
        }

        // PRIMARY KEY (run_id, seq) - the constraint that refuses a `seq`
        // allocated outside the insert transaction (invariant 2).
        let pk: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM pragma_table_info('run_events') WHERE pk > 0 ORDER BY pk",
                )
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(pk, vec!["run_id".to_string(), "seq".to_string()]);

        // §2.3 specifies SIX indexes on `run_events` AND the columns of each.
        // A name proves nothing on its own - an index on the wrong columns
        // still answers to it - so every entry below is transcribed from
        // `docs/DOKONCZENIE_RAG_I_ZDARZENIA.md` §2.3 and not from
        // `INITIAL_SCHEMA`, which would only compare the constant with itself.
        // The set is compared for EQUALITY, so an index nobody wrote down has
        // to reach the specification before it can reach the schema.
        let expected_indexes: &[(&str, &[&str], bool, bool)] = &[
            ("ix_run_events_actor", &["actor_id", "at_ms"], false, false),
            ("ix_run_events_corr", &["correlation_id"], false, false),
            (
                "ix_run_events_org",
                &["org_id", "at_ms", "run_id", "seq"],
                false,
                false,
            ),
            (
                "ix_run_events_origin",
                &["origin", "at_ms", "run_id", "seq"],
                false,
                false,
            ),
            ("ix_run_events_time", &["at_ms", "run_id", "seq"], false, false),
            (
                "ux_run_events_idem",
                &["run_id", "idempotency_key"],
                true,
                true,
            ),
        ];

        // `origin` separates the indexes §2.3 writes out ('c') from the one
        // SQLite builds for `PRIMARY KEY (run_id, seq)` ('pk'), which has no
        // CREATE INDEX of its own and is asserted above through
        // `pragma_table_info`. Anything else - a UNIQUE constraint smuggled
        // into the table body, say - would show up here as a third class.
        let index_list: Vec<(String, bool, String, bool)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name, \"unique\", origin, partial \
                     FROM pragma_index_list('run_events') ORDER BY name",
                )
                .unwrap();
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? != 0,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? != 0,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        let implicit = index_list
            .iter()
            .filter(|(_, _, origin, _)| origin != "c")
            .count();
        assert_eq!(
            implicit, 1,
            "the primary key is the only index §2.3 leaves to SQLite: {index_list:?}"
        );

        let created: Vec<&(String, bool, String, bool)> = index_list
            .iter()
            .filter(|(_, _, origin, _)| origin == "c")
            .collect();
        let names: Vec<&str> = created.iter().map(|(name, ..)| name.as_str()).collect();
        let expected_names: Vec<&str> = expected_indexes.iter().map(|(name, ..)| *name).collect();
        assert_eq!(
            names, expected_names,
            "the index set is not the one §2.3 lists"
        );

        for (name, columns, unique, partial) in expected_indexes {
            let actual = created
                .iter()
                .find(|(actual_name, ..)| actual_name.as_str() == *name)
                .expect("the name set was compared above");
            assert_eq!(actual.1, *unique, "index {name} has the wrong uniqueness");
            assert_eq!(
                actual.3, *partial,
                "index {name} covers a different share of the table than §2.3 says"
            );
            let actual_columns: Vec<String> = {
                let mut stmt = conn
                    .prepare(&format!(
                        "SELECT name FROM pragma_index_info('{name}') ORDER BY seqno"
                    ))
                    .unwrap();
                stmt.query_map([], |row| row.get::<_, String>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
            };
            let actual_columns: Vec<&str> = actual_columns.iter().map(String::as_str).collect();
            assert_eq!(
                actual_columns,
                columns.to_vec(),
                "index {name} covers the wrong columns"
            );
        }

        // WHICH rows the one partial index leaves out. The `partial` flag above
        // only says that a predicate exists; §2.3 names it, and a different one
        // would quietly change which repeats deduplicate.
        let idem_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master \
                  WHERE type = 'index' AND name = 'ux_run_events_idem'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let normalized = idem_sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            normalized.contains("WHERE idempotency_key IS NOT NULL"),
            "the idempotency index skips the wrong rows: {normalized}"
        );

        let auto_vacuum: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            auto_vacuum, 2,
            "auto_vacuum is {auto_vacuum}, expected 2 (INCREMENTAL) - retention \
             deletes in bulk and would otherwise never return a page"
        );
    }

    /// Reopening must not re-run a migration or lose the pragma.
    #[test]
    fn opening_an_existing_log_is_idempotent() {
        use super::MIGRATIONS;
        let dir = tempfile::tempdir().unwrap();
        let first = super::open_pool_at(&dir.path().join("events.db")).unwrap();
        drop(first);
        let second = super::open_pool_at(&dir.path().join("events.db")).unwrap();
        let conn = second.read().unwrap();
        let versions: i64 = conn
            .query_row("SELECT COUNT(*) FROM events_schema_version", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            versions,
            MIGRATIONS.len() as i64,
            "a migration was applied twice"
        );
        let auto_vacuum: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        assert_eq!(auto_vacuum, 2);
    }
}
