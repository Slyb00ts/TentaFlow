// ===== File: project_studio/project_db.rs - pool cache for per-project project.db files =====
//
// Every project stores its content (sources, files, ingest jobs, activity,
// settings, tags) in its own SQLite file `<dir_path>/project.db`. This module
// keeps a bounded cache of open pools (LRU eviction + idle sweeper) so the
// process never holds hundreds of open SQLite files while still avoiding a
// reopen-per-request. Migrations run on EVERY open, so an upgraded binary
// transparently upgrades a project the first time it is touched.

use std::path::Path;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use anyhow::{anyhow, Result};
use dashmap::DashMap;
use parking_lot::Mutex;
use rusqlite::Connection;
use tracing::{info, warn};

use crate::db::DbPool;

/// Upper bound of simultaneously open per-project pools. Above it the least
/// recently used idle pool is checkpointed and dropped.
const MAX_OPEN_POOLS: usize = 16;

/// A pool untouched for this long is closed by the idle sweeper.
const IDLE_CLOSE: Duration = Duration::from_secs(600);

struct Entry {
    pool: DbPool,
    last_used_ms: AtomicI64,
}

fn registry() -> &'static DashMap<String, Arc<Entry>> {
    static REG: OnceLock<DashMap<String, Arc<Entry>>> = OnceLock::new();
    REG.get_or_init(DashMap::new)
}

fn pool_identities() -> &'static DashMap<usize, (Weak<crate::db::Db>, String)> {
    static IDENTITIES: OnceLock<DashMap<usize, (Weak<crate::db::Db>, String)>> = OnceLock::new();
    IDENTITIES.get_or_init(DashMap::new)
}

fn opening_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

static FROZEN: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static COLD_OPEN_COUNT: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub fn cold_open_count() -> u64 {
    COLD_OPEN_COUNT.load(Ordering::Relaxed)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Validates a project id used as a registry key and (indirectly) a path
/// component. Project ids are server-minted UUIDv4 (lowercase hex + hyphens);
/// anything outside `[a-z0-9-]` - in particular `/`, `\` and `..` - is
/// rejected so a hostile wire value can never traverse out of the projects
/// tree, even though `dir_path` itself is read from the registry and never
/// recomputed from the id.
pub fn validate_project_id(project_id: &str) -> Result<()> {
    if project_id.is_empty() || project_id.len() > 64 {
        return Err(anyhow!("invalid project_id"));
    }
    if !project_id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(anyhow!("invalid project_id"));
    }
    Ok(())
}

fn registered_dir(project_id: &str) -> Result<String> {
    let central = super::db::pool()?;
    let conn = central
        .read()
        .map_err(|e| anyhow!("projects registry read: {e}"))?;
    conn.query_row(
        "SELECT p.dir_path FROM projects p WHERE p.project_id=?1 AND NOT EXISTS (\
         SELECT 1 FROM project_admissions a WHERE a.project_id=p.project_id AND a.kind='delete')",
        [project_id],
        |row| row.get(0),
    )
    .map_err(|_| anyhow!("project is unavailable in registry"))
}

/// Returns the pool for `project_id`, opening `<dir_path>/project.db` when it
/// is not cached. `dir_path` is read from the central registry (single source
/// of truth - NOT recomputed from the id), migrations run on every fresh open
/// and the resulting schema version is mirrored into
/// `projects.schema_version_cache`.
pub fn open(project_id: &str) -> Result<DbPool> {
    validate_project_id(project_id)?;
    if FROZEN.load(Ordering::SeqCst) {
        return Err(anyhow!("project storage is frozen (migration in progress)"));
    }

    registered_dir(project_id)?;
    if let Some(entry) = registry().get(project_id) {
        entry.last_used_ms.store(now_ms(), Ordering::Relaxed);
        return Ok(entry.pool.clone());
    }

    // Cold opens must publish one pool before another caller can migrate or
    // write through a different SQLite connection to the same project.
    let _opening = opening_lock().lock();
    if FROZEN.load(Ordering::SeqCst) {
        return Err(anyhow!("project storage is frozen (migration in progress)"));
    }
    let dir_path = registered_dir(project_id)?;
    if let Some(entry) = registry().get(project_id) {
        entry.last_used_ms.store(now_ms(), Ordering::Relaxed);
        return Ok(entry.pool.clone());
    }

    let (pool, version) = open_pool_at(Path::new(&dir_path))?;
    #[cfg(test)]
    COLD_OPEN_COUNT.fetch_add(1, Ordering::Relaxed);
    {
        let content_conn = pool
            .write()
            .map_err(|e| anyhow!("project content write: {e}"))?;
        let content_tx = content_conn.unchecked_transaction()?;
        content_tx.execute(
            "UPDATE settings SET value = value WHERE key = 'project_key_prefix'",
            [],
        )?;
        let central = super::db::pool()?;
        let central_conn = central
            .read()
            .map_err(|e| anyhow!("projects registry read: {e}"))?;
        let prefix: String = central_conn.query_row(
            "SELECT key_prefix FROM projects WHERE project_id = ?1",
            rusqlite::params![project_id],
            |row| row.get(0),
        )?;
        drop(central_conn);
        content_tx.execute(
            "INSERT INTO settings(key,value) VALUES ('project_key_prefix',?1) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![prefix],
        )?;
        content_tx.execute(
            "UPDATE tasks SET task_key = ?1 || '-' || task_no WHERE task_key <> ?1 || '-' || task_no",
            rusqlite::params![prefix],
        )?;
        let legacy_links: Vec<i64> = {
            let mut stmt = content_tx
                .prepare("SELECT link_id FROM task_links WHERE relation_id='' ORDER BY link_id")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            let links = rows.collect::<rusqlite::Result<_>>()?;
            links
        };
        for link_id in legacy_links {
            content_tx.execute(
                "UPDATE task_links SET relation_id=?1,source_project_id=?2,target_project_id=?2 \
                 WHERE link_id=?3 AND relation_id=''",
                rusqlite::params![uuid::Uuid::new_v4().to_string(), project_id, link_id],
            )?;
        }
        content_tx.commit()?;
    }

    // Fresh open only: close jobs orphaned by a restart, then GC stale upload
    // parts and unreferenced blobs - both need the pool but must not observe a
    // half-initialised registry entry.
    super::ingest::recover_orphaned_jobs(&pool);
    super::ingest::cleanup_files_dir(&pool, Path::new(&dir_path));

    // Mirror the applied schema version so admin tooling can spot projects
    // that still need a data upgrade without opening each file.
    if let Ok(central) = super::db::pool() {
        if let Ok(conn) = central.write() {
            let _ = conn.execute(
                "UPDATE projects SET schema_version_cache = ?1 WHERE project_id = ?2",
                rusqlite::params![version, project_id],
            );
        }
    }

    let entry = Arc::new(Entry {
        pool: pool.clone(),
        last_used_ms: AtomicI64::new(now_ms()),
    });
    pool_identities().insert(
        Arc::as_ptr(&pool) as usize,
        (Arc::downgrade(&pool), project_id.to_string()),
    );
    registry().insert(project_id.to_string(), entry);
    evict_lru_over_cap();
    Ok(pool)
}

/// Opens `<dir>/project.db`, applies the standard PRAGMAs and runs the
/// per-project migrations. Returns the pool and the applied schema version.
/// The directory must already exist (project create builds it): silently
/// creating it here would materialise an empty project.db under a wrong or
/// stale `dir_path` and mask the real problem.
pub(crate) fn open_pool_at(dir: &Path) -> Result<(DbPool, i64)> {
    if !dir.is_dir() {
        return Err(anyhow!(
            "project directory '{}' does not exist",
            dir.display()
        ));
    }
    let db_path = dir.join("project.db");
    let conn = Connection::open(&db_path)?;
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
    let version = run_project_migrations(&conn)?;
    Ok((Arc::new(crate::db::Db::from_connection(conn)), version))
}

/// Project id of a pool handed out by [`open`]. A `DbPool` carries no path, so
/// pointer identity against this cache is the only way back from a handle to
/// its project - the terminal-run path (`schedules::settle`) has nothing else
/// to resolve a notification target from.
pub fn project_id_of(pool: &DbPool) -> Option<String> {
    let key = Arc::as_ptr(pool) as usize;
    let identity = pool_identities().get(&key)?;
    if identity
        .value()
        .0
        .upgrade()
        .is_some_and(|known| Arc::ptr_eq(&known, pool))
    {
        Some(identity.value().1.clone())
    } else {
        drop(identity);
        pool_identities().remove(&key);
        None
    }
}

/// Checkpoints and drops the cached pool for `project_id`. The SQLite file is
/// NOT removed. Safe to call for projects that were never opened.
pub fn close(project_id: &str) {
    if let Some((_, entry)) = registry().remove(project_id) {
        checkpoint_entry(project_id, &entry);
    }
}

fn checkpoint_entry(project_id: &str, entry: &Entry) {
    match entry.pool.write() {
        Ok(conn) => {
            if let Err(e) = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE") {
                warn!(project_id, "project.db WAL checkpoint failed: {e}");
            }
        }
        Err(e) => warn!(project_id, "project.db checkpoint lock failed: {e}"),
    }
}

/// Drops the least recently used entries while the cache is over
/// `MAX_OPEN_POOLS`. Called after every insert; the pool `Arc` held by an
/// in-flight job stays alive until that job drops it.
fn evict_lru_over_cap() {
    while registry().len() > MAX_OPEN_POOLS {
        let mut oldest: Option<(String, i64)> = None;
        for item in registry().iter() {
            let ts = item.value().last_used_ms.load(Ordering::Relaxed);
            if oldest.as_ref().map(|(_, o)| ts < *o).unwrap_or(true) {
                oldest = Some((item.key().clone(), ts));
            }
        }
        match oldest {
            Some((key, _)) => close(&key),
            None => break,
        }
    }
    pool_identities().retain(|_, (pool, _)| pool.strong_count() != 0);
}

/// Spawns the background sweeper closing pools idle for longer than
/// `IDLE_CLOSE`. Call once at startup from within the tokio runtime.
pub fn spawn_idle_sweeper() {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let cutoff = now_ms() - IDLE_CLOSE.as_millis() as i64;
            let idle: Vec<String> = registry()
                .iter()
                .filter(|e| e.value().last_used_ms.load(Ordering::Relaxed) < cutoff)
                .map(|e| e.key().clone())
                .collect();
            for key in idle {
                info!(project_id = %key, "closing idle project.db pool");
                close(&key);
            }
        }
    });
}

/// Freezes (or unfreezes) per-project SQLite access for the duration of a
/// data-directory migration. Freezing checkpoints and drops every cached
/// pool; new opens are rejected until unfrozen (same contract as
/// `addon::storage_sql::set_addon_storage_frozen`).
pub fn set_frozen(frozen: bool) {
    let _opening = opening_lock().lock();
    FROZEN.store(frozen, Ordering::SeqCst);
    if frozen {
        let keys: Vec<String> = registry().iter().map(|e| e.key().clone()).collect();
        for key in keys {
            close(&key);
        }
    }
}

/// Checkpoints every open per-project database. Call at shutdown next to
/// `db::checkpoint_wal` so no project.db is left with an unflushed WAL.
pub fn checkpoint_all() {
    for item in registry().iter() {
        checkpoint_entry(item.key(), item.value());
    }
}

/// Versioned migration runner for a single project.db. Tracks applied
/// versions in `project_schema_version`; returns the highest applied version.
fn run_project_migrations(conn: &Connection) -> Result<i64> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_schema_version (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )?;

    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM project_schema_version",
        [],
        |row| row.get(0),
    )?;

    let mut latest = current;
    for (version, sql) in MIGRATIONS_PROJECT {
        if *version > current {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute(
                "INSERT INTO project_schema_version (version) VALUES (?1)",
                rusqlite::params![version],
            )?;
            tx.commit()?;
            latest = *version;
        }
    }
    Ok(latest)
}

/// Highest per-project schema version this binary knows. An archive produced by
/// a NEWER node is refused on import rather than migrated blindly.
pub const LATEST_SCHEMA_VERSION: i64 = SERVICE_REPORTS_VERSION;

/// The number of the service reports in the order of migrations. It is written
/// here and nowhere else.
const SERVICE_REPORTS_VERSION: i64 = 10;

/// Ordered per-project schema migrations (F4+ tables land as further entries).
const MIGRATIONS_PROJECT: &[(i64, &str)] = &[
    (1, PROJECT_SCHEMA_V1),
    (2, PROJECT_SCHEMA_V2),
    (3, PROJECT_SCHEMA_V3),
    (4, PROJECT_SCHEMA_V4),
    (5, PROJECT_SCHEMA_V5),
    (6, PROJECT_SCHEMA_V6),
    (7, PROJECT_SCHEMA_V7),
    (8, PROJECT_SCHEMA_V8),
    (9, PROJECT_SCHEMA_V9),
    (SERVICE_REPORTS_VERSION, SERVICE_REPORTS_SCHEMA),
];

/// Service reports. The moments of a report are kept as they happened and its
/// deadlines as they were counted, so a list sorts without a calendar. A mark
/// is one warning or overrun of one count of one deadline, and the unique key
/// is what makes it single.
const SERVICE_REPORTS_SCHEMA: &str = "
CREATE TABLE service_reports (
    report_id TEXT PRIMARY KEY,
    report_no INTEGER NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    source TEXT NOT NULL CHECK(source IN ('program','own','email','phone')),
    reporter TEXT NOT NULL,
    author_id TEXT NOT NULL,
    arrived_ms INTEGER NOT NULL,
    entered_ms INTEGER NOT NULL,
    counted_from_ms INTEGER NOT NULL,
    category TEXT CHECK(category IN ('critical','serious','low')),
    round INTEGER NOT NULL,
    repair_round INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('new','repairing','waiting','check','closed')),
    repairer_id TEXT NOT NULL,
    received_ms INTEGER,
    reacted_ms INTEGER,
    workaround_ms INTEGER,
    finished_ms INTEGER,
    outside INTEGER NOT NULL CHECK(outside IN (0,1)),
    element TEXT NOT NULL,
    closed_ms INTEGER,
    reaction_warn_ms INTEGER NOT NULL,
    reaction_due_ms INTEGER NOT NULL,
    workaround_due_ms INTEGER NOT NULL,
    repair_from_ms INTEGER NOT NULL,
    repair_warn_ms INTEGER NOT NULL,
    repair_due_ms INTEGER NOT NULL,
    repair_due_before_workaround_ms INTEGER,
    next_check_ms INTEGER
);
CREATE INDEX idx_service_reports_state ON service_reports(state);
CREATE INDEX idx_service_reports_next_check ON service_reports(next_check_ms);
CREATE TABLE service_report_entries (
    entry_id INTEGER PRIMARY KEY AUTOINCREMENT,
    report_id TEXT NOT NULL REFERENCES service_reports(report_id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL,
    author_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    text TEXT NOT NULL,
    details_json TEXT NOT NULL,
    attachments_json TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX idx_service_report_entries_report ON service_report_entries(report_id,entry_id);
CREATE TABLE service_report_marks (
    mark_id INTEGER PRIMARY KEY AUTOINCREMENT,
    report_id TEXT NOT NULL REFERENCES service_reports(report_id) ON DELETE CASCADE,
    round INTEGER NOT NULL,
    target TEXT NOT NULL CHECK(target IN ('reaction','workaround','repair')),
    kind TEXT NOT NULL CHECK(kind IN ('warning','overrun')),
    category TEXT CHECK(category IN ('critical','serious','low')),
    due_ms INTEGER NOT NULL,
    until_ms INTEGER,
    late_minutes INTEGER,
    unit TEXT NOT NULL CHECK(unit IN ('working_hours','working_days','calendar_days')),
    day_minutes INTEGER NOT NULL,
    recorded_ms INTEGER NOT NULL,
    announced INTEGER NOT NULL DEFAULT 0 CHECK(announced IN (0,1)),
    UNIQUE(report_id,round,target,kind),
    CHECK(kind='warning' OR category IS NOT NULL)
);
CREATE INDEX idx_service_report_marks_new ON service_report_marks(mark_id) WHERE announced=0;
CREATE TABLE service_settings_changes (
    change_id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    author_id TEXT NOT NULL,
    before_json TEXT NOT NULL,
    after_json TEXT NOT NULL
);
";

const PROJECT_SCHEMA_V1: &str = "
CREATE TABLE sources (
    source_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('document','url','git','zip','api_spec')),
    name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','indexing','ready','error','cancelled')),
    config_json TEXT NOT NULL DEFAULT '{}', error TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE source_files (
    file_id TEXT PRIMARY KEY, source_id TEXT NOT NULL, path TEXT NOT NULL,
    sha256 TEXT NOT NULL DEFAULT '', size_bytes INTEGER NOT NULL DEFAULT 0,
    mime TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','indexing','ready','skipped','error')),
    error TEXT NOT NULL DEFAULT '', chunk_count INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(source_id, path)
);
CREATE INDEX idx_source_files_source ON source_files(source_id, status);
CREATE TABLE ingest_jobs (
    job_id TEXT PRIMARY KEY, source_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','success','failed','cancelled')),
    files_total INTEGER NOT NULL DEFAULT 0, files_done INTEGER NOT NULL DEFAULT 0,
    chunks_done INTEGER NOT NULL DEFAULT 0, error TEXT NOT NULL DEFAULT '',
    started_by TEXT NOT NULL, started_at TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at TEXT
);
CREATE INDEX idx_ingest_jobs_source ON ingest_jobs(source_id, started_at DESC);
CREATE TABLE activity_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    actor_user_id TEXT NOT NULL DEFAULT '',
    actor_kind TEXT NOT NULL DEFAULT 'user' CHECK(actor_kind IN ('user','agent','system')),
    action TEXT NOT NULL, object_type TEXT NOT NULL DEFAULT '',
    object_id TEXT NOT NULL DEFAULT '', details_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE settings ( key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '' );
CREATE TABLE tags (
    tag_id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    created_by TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
";

/// F2: manual test cases + versions + tags, suites, runs with pinned item
/// snapshots, tasks/defects with comments and agent generation runs. Cases
/// carry `review_state` - agent output stays 'pending' (hidden everywhere)
/// until review. Run items snapshot case_version + case_title, steps copy
/// action/expected from the case content, so later edits never mutate a
/// running execution.
const PROJECT_SCHEMA_V2: &str = "
CREATE TABLE test_cases (
    case_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'manual' CHECK(kind IN ('manual','ui','api','unit','perf','security')),
    title TEXT NOT NULL,
    priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('low','medium','high','critical')),
    status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','review','approved','deprecated')),
    status_reason TEXT NOT NULL DEFAULT '',
    review_state TEXT NOT NULL DEFAULT '' CHECK(review_state IN ('','pending','accepted')),
    origin TEXT NOT NULL DEFAULT 'user' CHECK(origin IN ('user','agent')),
    generation_run_id TEXT NOT NULL DEFAULT '',
    provenance_json TEXT NOT NULL DEFAULT '{}',
    linked_sources_json TEXT NOT NULL DEFAULT '[]',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    language TEXT NOT NULL DEFAULT 'pl',
    current_version INTEGER NOT NULL DEFAULT 1,
    content_json TEXT NOT NULL DEFAULT '{}',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_test_cases_filter ON test_cases(kind, status, review_state, updated_at DESC);
CREATE INDEX idx_test_cases_generation ON test_cases(generation_run_id);
CREATE TABLE test_case_versions (
    case_id TEXT NOT NULL, version INTEGER NOT NULL,
    content_json TEXT NOT NULL DEFAULT '{}',
    change_note TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (case_id, version)
);
CREATE TABLE case_tags (
    case_id TEXT NOT NULL, tag_id TEXT NOT NULL,
    PRIMARY KEY (case_id, tag_id)
);
CREATE INDEX idx_case_tags_tag ON case_tags(tag_id);
CREATE TABLE test_suites (
    suite_id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE suite_cases (
    suite_id TEXT NOT NULL, case_id TEXT NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (suite_id, case_id)
);
CREATE TABLE test_runs (
    run_id TEXT PRIMARY KEY,
    run_no INTEGER NOT NULL UNIQUE,
    name TEXT NOT NULL,
    suite_id TEXT NOT NULL DEFAULT '',
    run_type TEXT NOT NULL DEFAULT 'manual',
    environment_id TEXT NOT NULL DEFAULT '',
    env_note TEXT NOT NULL DEFAULT '',
    assignment_mode TEXT NOT NULL CHECK(assignment_mode IN ('single','per_case','pool')),
    status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','completed','cancelled')),
    closed_by TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    started_at TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at TEXT
);
CREATE TABLE test_run_items (
    item_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    case_id TEXT NOT NULL,
    case_title TEXT NOT NULL,
    case_version INTEGER NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    assigned_to TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','in_progress','passed','failed','blocked','skipped')),
    result_note TEXT NOT NULL DEFAULT '',
    tester_config TEXT NOT NULL DEFAULT '',
    duration_secs INTEGER NOT NULL DEFAULT 0,
    attachments_json TEXT NOT NULL DEFAULT '[]',
    claimed_at TEXT,
    finished_at TEXT,
    UNIQUE(run_id, case_id)
);
CREATE INDEX idx_run_items_run ON test_run_items(run_id, position);
CREATE INDEX idx_run_items_assignee ON test_run_items(assigned_to, status);
CREATE TABLE test_run_steps (
    item_id TEXT NOT NULL, step_index INTEGER NOT NULL,
    action TEXT NOT NULL DEFAULT '',
    expected TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (item_id, step_index)
);
CREATE TABLE tasks (
    task_id TEXT PRIMARY KEY,
    task_no INTEGER NOT NULL UNIQUE,
    task_type TEXT NOT NULL DEFAULT 'task' CHECK(task_type IN ('task','defect')),
    title TEXT NOT NULL,
    description_md TEXT NOT NULL DEFAULT '',
    severity TEXT NOT NULL DEFAULT '' CHECK(severity IN ('','low','medium','high','critical')),
    priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('low','medium','high','critical')),
    status TEXT NOT NULL DEFAULT 'todo' CHECK(status IN ('todo','in_progress','review','done')),
    assigned_to TEXT NOT NULL DEFAULT '',
    due_date TEXT NOT NULL DEFAULT '',
    links_json TEXT NOT NULL DEFAULT '[]',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_tasks_filter ON tasks(task_type, status, updated_at DESC);
CREATE INDEX idx_tasks_assignee ON tasks(assigned_to, status);
CREATE TABLE task_comments (
    comment_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    author_user_id TEXT NOT NULL,
    body_md TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    edited_at TEXT
);
CREATE INDEX idx_task_comments_task ON task_comments(task_id, created_at);
CREATE TABLE generation_runs (
    gen_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'manual',
    status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','review','accepted','rejected','failed','cancelled')),
    agent_id TEXT NOT NULL,
    agent_run_id TEXT NOT NULL DEFAULT '',
    source_ids_json TEXT NOT NULL DEFAULT '[]',
    instructions TEXT NOT NULL DEFAULT '',
    requested_count INTEGER NOT NULL DEFAULT 0,
    max_cases INTEGER NOT NULL DEFAULT 10,
    cases_generated INTEGER NOT NULL DEFAULT 0,
    cases_accepted INTEGER NOT NULL DEFAULT 0,
    cases_rejected INTEGER NOT NULL DEFAULT 0,
    error TEXT NOT NULL DEFAULT '',
    started_by TEXT NOT NULL,
    started_at TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at TEXT
);
CREATE INDEX idx_generation_runs_started ON generation_runs(started_at DESC);
CREATE INDEX idx_generation_runs_agent_run ON generation_runs(agent_run_id);
CREATE TABLE generation_run_sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    gen_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    case_id TEXT NOT NULL DEFAULT '',
    excerpt TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_generation_run_sources_gen ON generation_run_sources(gen_id);
";

/// F3: test environments (admin-gated for private addresses), build profiles
/// for unit-test sources, automated-run metadata (runner binding + watchdog +
/// perf aggregates), run artifacts and the git-source access token.
///
/// test_runs / test_run_items are REBUILT (SQLite cannot alter a CHECK
/// constraint) via the documented 12-step procedure: create the new table
/// with the extended status CHECK, copy every row with an explicit column
/// list, drop the old table, rename, recreate the indexes. The v2 schema has
/// no FOREIGN KEY constraints, so no foreign_keys toggling is needed and the
/// whole rebuild stays inside the migration transaction. `run_no INTEGER
/// UNIQUE` and `UNIQUE(run_id, case_id)` are declared again in the new DDL,
/// so their implicit indexes survive the rebuild too.
const PROJECT_SCHEMA_V3: &str = "
CREATE TABLE environments (
    environment_id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    env_type TEXT NOT NULL DEFAULT 'web' CHECK(env_type IN ('web','api')),
    base_url TEXT NOT NULL,
    auth_type TEXT NOT NULL DEFAULT 'none' CHECK(auth_type IN ('none','bearer','api_key','basic')),
    secret_enc TEXT NOT NULL DEFAULT '',
    extra_headers_json TEXT NOT NULL DEFAULT '{}',
    host_allowlist_json TEXT NOT NULL DEFAULT '[]',
    approval_status TEXT NOT NULL DEFAULT 'pending' CHECK(approval_status IN ('pending','approved','rejected')),
    approval_reason TEXT NOT NULL DEFAULT '',
    is_private_address INTEGER NOT NULL DEFAULT 0,
    justification TEXT NOT NULL DEFAULT '',
    requested_by TEXT NOT NULL,
    decided_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    decided_at TEXT
);
CREATE INDEX idx_environments_status ON environments(approval_status);
CREATE TABLE build_profiles (
    profile_id TEXT PRIMARY KEY,
    source_id TEXT NOT NULL UNIQUE,
    toolchain TEXT NOT NULL CHECK(toolchain IN ('python','node','dotnet','jvm','rust','go')),
    base_image TEXT NOT NULL DEFAULT '',
    install_cmd TEXT NOT NULL DEFAULT '',
    test_cmd TEXT NOT NULL DEFAULT '',
    workdir TEXT NOT NULL DEFAULT '',
    proposed_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE auto_run_meta (
    run_id TEXT PRIMARY KEY,
    environment_id TEXT NOT NULL DEFAULT '',
    runner_service_id TEXT NOT NULL DEFAULT '',
    runner_endpoint TEXT NOT NULL DEFAULT '',
    runner_job_id TEXT NOT NULL DEFAULT '',
    perf_profile_json TEXT NOT NULL DEFAULT '{}',
    perf_summary_json TEXT NOT NULL DEFAULT '[]',
    perf_timeline_json TEXT NOT NULL DEFAULT '[]',
    last_poll_at TEXT NOT NULL DEFAULT '',
    failed_polls INTEGER NOT NULL DEFAULT 0,
    watchdog_deadline_ms INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE run_artifacts (
    artifact_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    item_id TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'other' CHECK(kind IN ('log','screenshot','trace','junit','perf_stats','har','other')),
    rel_path TEXT NOT NULL,
    sha256 TEXT NOT NULL DEFAULT '',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    mime TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_run_artifacts_run ON run_artifacts(run_id);
CREATE INDEX idx_run_artifacts_item ON run_artifacts(item_id);
ALTER TABLE sources ADD COLUMN secret_enc TEXT NOT NULL DEFAULT '';
CREATE TABLE test_runs_v3 (
    run_id TEXT PRIMARY KEY,
    run_no INTEGER NOT NULL UNIQUE,
    name TEXT NOT NULL,
    suite_id TEXT NOT NULL DEFAULT '',
    run_type TEXT NOT NULL DEFAULT 'manual',
    environment_id TEXT NOT NULL DEFAULT '',
    env_note TEXT NOT NULL DEFAULT '',
    assignment_mode TEXT NOT NULL CHECK(assignment_mode IN ('single','per_case','pool')),
    status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','completed','cancelled','error')),
    closed_by TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    started_at TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at TEXT
);
INSERT INTO test_runs_v3 (run_id, run_no, name, suite_id, run_type, environment_id,
    env_note, assignment_mode, status, closed_by, created_by, started_at, finished_at)
SELECT run_id, run_no, name, suite_id, run_type, environment_id,
    env_note, assignment_mode, status, closed_by, created_by, started_at, finished_at
FROM test_runs;
DROP TABLE test_runs;
ALTER TABLE test_runs_v3 RENAME TO test_runs;
CREATE TABLE test_run_items_v3 (
    item_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    case_id TEXT NOT NULL,
    case_title TEXT NOT NULL,
    case_version INTEGER NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    assigned_to TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','in_progress','passed','failed','blocked','skipped','running','error')),
    result_note TEXT NOT NULL DEFAULT '',
    tester_config TEXT NOT NULL DEFAULT '',
    duration_secs INTEGER NOT NULL DEFAULT 0,
    attachments_json TEXT NOT NULL DEFAULT '[]',
    claimed_at TEXT,
    finished_at TEXT,
    UNIQUE(run_id, case_id)
);
INSERT INTO test_run_items_v3 (item_id, run_id, case_id, case_title, case_version,
    position, assigned_to, status, result_note, tester_config, duration_secs,
    attachments_json, claimed_at, finished_at)
SELECT item_id, run_id, case_id, case_title, case_version,
    position, assigned_to, status, result_note, tester_config, duration_secs,
    attachments_json, claimed_at, finished_at
FROM test_run_items;
DROP TABLE test_run_items;
ALTER TABLE test_run_items_v3 RENAME TO test_run_items;
CREATE INDEX idx_run_items_run ON test_run_items(run_id, position);
CREATE INDEX idx_run_items_assignee ON test_run_items(assigned_to, status);
";

/// F4: run schedules with their trigger history and ML Studio links.
///
/// Pure additive migration - no table is rebuilt, because no existing CHECK
/// changes: `test_runs.run_type` has never been constrained (so the new 'perf'
/// schedules write it freely) and `tasks.status` already allows exactly the
/// four kanban columns.
///
/// `next_run_at` is NULLABLE on purpose: the loop selects `next_run_at <= now`
/// and an empty string would sort BEFORE every timestamp, making a finished
/// one-shot schedule permanently "due". NULL never satisfies the comparison.
///
/// `assignment_mode` keeps the run-level CHECK; automated and perf schedules
/// store 'pool' (what `create_auto_run` writes), manual ones the tester's choice.
const PROJECT_SCHEMA_V4: &str = "
CREATE TABLE schedules (
    schedule_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    auto_disabled INTEGER NOT NULL DEFAULT 0,
    run_type TEXT NOT NULL DEFAULT 'manual' CHECK(run_type IN ('manual','auto','perf')),
    suite_id TEXT NOT NULL DEFAULT '',
    case_ids_json TEXT NOT NULL DEFAULT '[]',
    environment_id TEXT NOT NULL DEFAULT '',
    runner_service_id TEXT NOT NULL DEFAULT '',
    perf_profile_json TEXT NOT NULL DEFAULT '{}',
    assignment_mode TEXT NOT NULL DEFAULT 'pool' CHECK(assignment_mode IN ('single','per_case','pool')),
    assignees_json TEXT NOT NULL DEFAULT '[]',
    schedule_kind TEXT NOT NULL CHECK(schedule_kind IN ('once','interval','cron')),
    schedule_expr TEXT NOT NULL,
    timezone TEXT NOT NULL DEFAULT 'UTC',
    next_run_at TEXT,
    last_trigger_at TEXT NOT NULL DEFAULT '',
    last_run_id TEXT NOT NULL DEFAULT '',
    last_status TEXT NOT NULL DEFAULT '',
    last_reason TEXT NOT NULL DEFAULT '',
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_schedules_due ON schedules(enabled, next_run_at);
CREATE TABLE schedule_runs (
    trigger_id TEXT PRIMARY KEY,
    schedule_id TEXT NOT NULL,
    scheduled_for TEXT NOT NULL DEFAULT '',
    fired_at TEXT NOT NULL DEFAULT (datetime('now')),
    outcome TEXT NOT NULL CHECK(outcome IN ('started','skipped','blocked','error')),
    reason TEXT NOT NULL DEFAULT '',
    run_id TEXT NOT NULL DEFAULT '',
    run_status TEXT NOT NULL DEFAULT '',
    actor TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_schedule_runs_schedule ON schedule_runs(schedule_id, fired_at DESC);
CREATE TABLE ml_links (
    link_id TEXT PRIMARY KEY,
    ml_project_id TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL DEFAULT '',
    origin TEXT NOT NULL CHECK(origin IN ('created_from_project','linked_existing')),
    sync_permissions INTEGER NOT NULL DEFAULT 0,
    role_map_json TEXT NOT NULL DEFAULT '[]',
    last_sync_at TEXT NOT NULL DEFAULT '',
    last_sync_result TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
";

const PROJECT_SCHEMA_V5: &str = "
DROP INDEX idx_tasks_filter;
DROP INDEX idx_tasks_assignee;
ALTER TABLE tasks RENAME TO tasks_legacy;
CREATE TABLE tasks (
    task_id TEXT PRIMARY KEY,
    task_no INTEGER NOT NULL UNIQUE,
    task_key TEXT NOT NULL UNIQUE,
    task_type TEXT NOT NULL,
    title TEXT NOT NULL,
    description_md TEXT NOT NULL DEFAULT '',
    severity TEXT NOT NULL DEFAULT '' CHECK(severity IN ('','low','medium','high','critical')),
    priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('low','medium','high','critical')),
    status TEXT NOT NULL DEFAULT 'todo' CHECK(status IN ('todo','in_progress','review','done')),
    assigned_to TEXT NOT NULL DEFAULT '',
    due_date TEXT NOT NULL DEFAULT '',
    parent_task_id TEXT,
    links_json TEXT NOT NULL DEFAULT '[]',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    archived_at TEXT
);
INSERT INTO tasks(task_id,task_no,task_key,task_type,title,description_md,severity,
    priority,status,assigned_to,due_date,links_json,attachments_json,created_by,created_at,updated_at)
SELECT task_id,task_no,'PR-' || task_no,
    CASE WHEN task_type = 'task' THEN 'technical' ELSE task_type END,
    title,description_md,severity,priority,status,assigned_to,due_date,
    links_json,attachments_json,created_by,created_at,updated_at FROM tasks_legacy;
DROP TABLE tasks_legacy;
CREATE INDEX idx_tasks_filter ON tasks(task_type,status,updated_at DESC);
CREATE INDEX idx_tasks_assignee ON tasks(assigned_to,status);
CREATE INDEX idx_tasks_parent ON tasks(parent_task_id);
CREATE TABLE task_types (
    type_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL,
    built_in INTEGER NOT NULL CHECK(built_in IN (0,1)),
    active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
INSERT INTO task_types(type_id,name,description,sort_order,built_in) VALUES
    ('feature','Feature','New product behavior',10,1),
    ('defect','Defect','Incorrect behavior',20,1),
    ('technical','Technical task','Engineering work',30,1),
    ('security','Security task','Security work',40,1),
    ('subtask','Subtask','Part of another task',50,1),
    ('epic','Epic','Group of related tasks',60,1);
CREATE TABLE task_events (
    event_id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL,
    at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    actor_kind TEXT NOT NULL CHECK(actor_kind IN ('user','agent','system')),
    actor_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    before_json TEXT NOT NULL DEFAULT 'null',
    after_json TEXT NOT NULL DEFAULT 'null'
);
CREATE INDEX idx_task_events_task ON task_events(task_id,event_id DESC);
INSERT INTO task_events(task_id,actor_kind,actor_id,kind,after_json)
SELECT task_id,'system','','imported',
    json_object('task_type',task_type,'status',status,'title',title)
FROM tasks;
CREATE TABLE task_links (
    link_id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_task_id TEXT NOT NULL REFERENCES tasks(task_id),
    target_task_id TEXT NOT NULL REFERENCES tasks(task_id),
    kind TEXT NOT NULL CHECK(kind IN ('related','duplicate','fs','ss','ff','sf')),
    lag_days INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK(source_task_id <> target_task_id),
    UNIQUE(source_task_id,target_task_id,kind)
);
CREATE INDEX idx_task_links_target ON task_links(target_task_id);
ALTER TABLE task_comments ADD COLUMN mention_user_ids_json TEXT NOT NULL DEFAULT '[]';
INSERT INTO settings(key,value) VALUES ('project_key_prefix','PR')
    ON CONFLICT(key) DO NOTHING;
INSERT INTO settings(key,value)
SELECT 'task_next_no',CAST(COALESCE(MAX(task_no),0)+1 AS TEXT) FROM tasks;
INSERT INTO settings(key,value)
SELECT 'project_key_prefix_locked',CASE WHEN COUNT(*) > 0 THEN '1' ELSE '0' END FROM tasks;
";

/// Which reading of a file its summary was written from. The same bytes can be
/// read into another text later (another page model, another protection rule),
/// so the digest of the file does not tell whether a summary is current.
/// `reading_id` is new for every indexing that wrote the fragments,
/// `reading_job_id` is the job that did it and `text_sha256` the digest of the
/// text the summary was written from. A row from before stays current: both of
/// its reading ids are empty, and its text is not known until the next reading.
const PROJECT_SCHEMA_V9: &str = "
ALTER TABLE source_files ADD COLUMN reading_id TEXT NOT NULL DEFAULT '';
ALTER TABLE source_files ADD COLUMN reading_job_id TEXT NOT NULL DEFAULT '';
ALTER TABLE file_summaries ADD COLUMN reading_id TEXT NOT NULL DEFAULT '';
ALTER TABLE file_summaries ADD COLUMN text_sha256 TEXT NOT NULL DEFAULT '';
";

/// TentaGraf tables. The graph of a project lives in its project.db so a
/// source file row and its graph contribution go in one transaction (the
/// `tg_documents` foreign key cascades from `source_files`).
const PROJECT_SCHEMA_V8: &str = crate::services::tentagraf::schema::SCHEMA_V1;

const PROJECT_SCHEMA_V7: &str = "
CREATE TABLE file_summaries (
    file_id TEXT PRIMARY KEY,
    source_id TEXT NOT NULL,
    path TEXT NOT NULL,
    sha256 TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK(status IN ('ready','error')),
    summary TEXT NOT NULL DEFAULT '',
    summary_tokens INTEGER NOT NULL DEFAULT 0,
    source_chars INTEGER NOT NULL DEFAULT 0,
    coverage_pct INTEGER NOT NULL DEFAULT 100,
    error TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_file_summaries_source ON file_summaries(source_id, status);
";

const PROJECT_SCHEMA_V6: &str = "
ALTER TABLE tasks ADD COLUMN resolution TEXT;
ALTER TABLE tasks ADD COLUMN resolution_reason TEXT;
CREATE TABLE task_type_catalogue_revision (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    revision INTEGER NOT NULL
);
INSERT INTO task_type_catalogue_revision(singleton,revision) VALUES (1,1);
CREATE TRIGGER task_type_catalogue_insert AFTER INSERT ON task_types BEGIN
    UPDATE task_type_catalogue_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER task_type_catalogue_update AFTER UPDATE ON task_types BEGIN
    UPDATE task_type_catalogue_revision SET revision=revision+1 WHERE singleton=1;
END;
CREATE TRIGGER task_type_catalogue_delete AFTER DELETE ON task_types BEGIN
    UPDATE task_type_catalogue_revision SET revision=revision+1 WHERE singleton=1;
END;
DROP INDEX idx_task_links_target;
ALTER TABLE task_links RENAME TO task_links_legacy;
CREATE TABLE task_links (
    link_id INTEGER PRIMARY KEY AUTOINCREMENT,
    relation_id TEXT NOT NULL,
    source_task_id TEXT NOT NULL,
    target_task_id TEXT NOT NULL,
    source_project_id TEXT NOT NULL,
    target_project_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('related','duplicate','fs','ss','ff','sf')),
    lag_days INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK(source_task_id <> target_task_id),
    UNIQUE(source_task_id,target_task_id,kind)
);
INSERT INTO task_links(link_id,relation_id,source_task_id,target_task_id,
    source_project_id,target_project_id,kind,lag_days,created_by,created_at)
SELECT link_id,'',source_task_id,target_task_id,'','',kind,lag_days,created_by,created_at
FROM task_links_legacy;
DROP TABLE task_links_legacy;
CREATE INDEX idx_task_links_target ON task_links(target_task_id);
CREATE UNIQUE INDEX idx_task_links_relation ON task_links(relation_id) WHERE relation_id<>'';
CREATE TABLE task_index_outbox (
    revision INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL,
    op TEXT NOT NULL CHECK(op IN ('upsert','delete')),
    snapshot_json TEXT NOT NULL
);
CREATE INDEX idx_task_index_outbox_task ON task_index_outbox(task_id,revision);
CREATE VIEW task_index_snapshots AS
SELECT t.task_id, json_object(
    'task_id',t.task_id,'task_no',t.task_no,'task_key',t.task_key,
    'task_type',t.task_type,'title',t.title,'severity',t.severity,
    'priority',t.priority,'status',t.status,'assigned_to',t.assigned_to,
    'due_date',t.due_date,'parent_task_id',t.parent_task_id,
    'links_json',t.links_json,
    'comment_count',(SELECT COUNT(*) FROM task_comments c WHERE c.task_id=t.task_id),
    'created_by',t.created_by,'created_at',t.created_at,'updated_at',t.updated_at,
    'archived_at',t.archived_at,'resolution',t.resolution,
    'resolution_reason',t.resolution_reason
) AS snapshot_json FROM tasks t;
INSERT INTO task_index_outbox(task_id,op,snapshot_json)
SELECT task_id,'upsert',snapshot_json FROM task_index_snapshots ORDER BY task_id;
CREATE TRIGGER task_index_insert AFTER INSERT ON tasks BEGIN
    INSERT INTO task_index_outbox(task_id,op,snapshot_json)
    SELECT task_id,'upsert',snapshot_json FROM task_index_snapshots WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER task_index_update AFTER UPDATE ON tasks BEGIN
    INSERT INTO task_index_outbox(task_id,op,snapshot_json)
    SELECT task_id,'upsert',snapshot_json FROM task_index_snapshots WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER task_index_delete AFTER DELETE ON tasks BEGIN
    INSERT INTO task_index_outbox(task_id,op,snapshot_json) VALUES (OLD.task_id,'delete','null');
END;
CREATE TRIGGER task_index_comment_insert AFTER INSERT ON task_comments BEGIN
    INSERT INTO task_index_outbox(task_id,op,snapshot_json)
    SELECT task_id,'upsert',snapshot_json FROM task_index_snapshots WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER task_index_comment_update AFTER UPDATE ON task_comments BEGIN
    INSERT INTO task_index_outbox(task_id,op,snapshot_json)
    SELECT task_id,'upsert',snapshot_json FROM task_index_snapshots WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER task_index_comment_delete AFTER DELETE ON task_comments BEGIN
    INSERT INTO task_index_outbox(task_id,op,snapshot_json)
    SELECT task_id,'upsert',snapshot_json FROM task_index_snapshots WHERE task_id=OLD.task_id;
END;
CREATE TRIGGER task_resolution_insert BEFORE INSERT ON tasks
WHEN (NEW.resolution IS NOT NULL AND
      (NEW.status<>'done' OR NEW.resolution<>'not_pursued' OR
       NEW.resolution_reason IS NULL OR trim(NEW.resolution_reason)='')) OR
     (NEW.resolution IS NULL AND NEW.resolution_reason IS NOT NULL)
BEGIN SELECT RAISE(ABORT,'invalid task resolution'); END;
CREATE TRIGGER task_resolution_update BEFORE UPDATE ON tasks
WHEN (NEW.resolution IS NOT NULL AND
      (NEW.status<>'done' OR NEW.resolution<>'not_pursued' OR
       NEW.resolution_reason IS NULL OR trim(NEW.resolution_reason)='')) OR
     (NEW.resolution IS NULL AND NEW.resolution_reason IS NOT NULL)
BEGIN SELECT RAISE(ABORT,'invalid task resolution'); END;
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_project_schema_stays_independent_of_addon_indexes() -> Result<()> {
        use sha2::{Digest, Sha256};

        // Projects and addons use the same TentaGraf schema. An unversioned
        // change to it would silently make old and freshly created projects
        // with the same schema version incompatible on archive restore.
        let conn = Connection::open_in_memory()?;
        assert_eq!(run_project_migrations(&conn)?, LATEST_SCHEMA_VERSION);
        let mut stmt = conn.prepare(
            "SELECT sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY type,name",
        )?;
        let mut digest = Sha256::new();
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            digest.update(row?.split_whitespace().collect::<Vec<_>>().join(" "));
            digest.update(b"\n");
        }
        assert_eq!(
            hex::encode(digest.finalize()),
            "1b801c54ecad7d5d4259e60ffafd1a29867c3f6a1de1c0df869e20f63a95d372"
        );
        Ok(())
    }

    #[test]
    fn validate_project_id_rejects_traversal_and_separators() {
        assert!(validate_project_id("").is_err());
        assert!(validate_project_id("..").is_err());
        assert!(validate_project_id("../etc").is_err());
        assert!(validate_project_id("a/b").is_err());
        assert!(validate_project_id("a\\b").is_err());
        assert!(validate_project_id("UPPER").is_err());
        assert!(validate_project_id("id with space").is_err());
        assert!(validate_project_id(&"x".repeat(65)).is_err());
        assert!(validate_project_id("0a1b2c3d-4e5f-4a6b-8c9d-0e1f2a3b4c5d").is_ok());
    }
}
