// ===== File: project_studio/db.rs - dedicated SQLite pool + migrations for Project Studio =====
//
// Project Studio ("Projekty") keeps its registry in a SEPARATE database file
// (`<data>/projects.db`), not in `tentaflow.db`. Because it is a different
// file, `owner_user_id`/`org_id` are application-level references to core
// `user_accounts`/`organizations` (TEXT columns, NO SQL foreign keys);
// identity always comes from the request `HandlerContext`, never from a join.
// Per-project content lives in `<dir_path>/project.db` (see `project_db.rs`).

use std::path::Path;
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, Result};
use rusqlite::{Connection, OptionalExtension};
use tracing::info;

use crate::db::DbPool;

/// Global handle to the Project Studio registry pool, set once in `init`.
/// Mirrors `ml_studio::db` so repository functions reach the connection
/// without threading the pool through every call site.
static PROJECT_STUDIO_POOL: OnceLock<DbPool> = OnceLock::new();

/// Returns the Project Studio pool, or an error if `init` has not run. The
/// module is initialised at startup next to `ml_studio::init`, so a reachable
/// handler normally finds the pool present; returning an error (instead of
/// panicking) keeps a handler from crashing the worker when the database was
/// never opened.
pub fn pool() -> Result<DbPool> {
    PROJECT_STUDIO_POOL
        .get()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("project_studio database not initialised"))
}

/// Forces a WAL checkpoint (TRUNCATE) on the central Project Studio database
/// so a shutdown does not leave an unflushed `-wal` file. No-op when the pool
/// was never initialised, so it is safe to call unconditionally at shutdown.
pub fn checkpoint_wal() -> Result<()> {
    let Some(pool) = PROJECT_STUDIO_POOL.get() else {
        return Ok(());
    };
    let conn = pool
        .write()
        .map_err(|e| anyhow::anyhow!("project_studio pool write: {}", e))?;
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?;
    info!("WAL checkpoint Project Studio wykonany");
    Ok(())
}

/// Opens (creating if absent) the dedicated Project Studio registry database,
/// applies the same performance PRAGMAs as core `db::init`, runs the module
/// migrations and publishes the pool. Idempotent: a second call leaves the
/// original pool in place and returns it.
pub fn init(db_path: &Path) -> Result<DbPool> {
    if let Some(existing) = PROJECT_STUDIO_POOL.get() {
        return Ok(existing.clone());
    }

    info!("Inicjalizacja bazy Project Studio: {:?}", db_path);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let pool = open_pool_at(db_path)?;
    let _ = PROJECT_STUDIO_POOL.set(pool.clone());
    info!("Baza Project Studio zainicjalizowana pomyslnie");
    Ok(pool)
}

/// Opens the registry at `db_path` without publishing it as the pool of the
/// process.
pub(crate) fn open_pool_at(db_path: &Path) -> Result<DbPool> {
    let conn = Connection::open(db_path)?;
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

    run_migrations(&conn)?;

    Ok(Arc::new(crate::db::Db::from_connection(conn)))
}

/// Versioned migration runner for the central Project Studio database. Tracks
/// applied versions in `project_studio_schema_version` and applies each
/// pending `(version, sql)` step in its own transaction.
fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_studio_schema_version (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )?;

    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM project_studio_schema_version",
        [],
        |row| row.get(0),
    )?;

    for (version, sql) in MIGRATIONS {
        if *version > current {
            info!("Migracja Project Studio {}", version);
            if *version == 5 {
                conn.pragma_update(None, "foreign_keys", "OFF")?;
            }
            let tx = conn.unchecked_transaction()?;
            let result = (|| -> Result<()> {
                tx.execute_batch(sql)?;
                if *version == 3 {
                    migrate_project_functions(&tx)?;
                }
                if *version == 4 {
                    assign_project_key_prefixes(&tx)?;
                }
                if *version == SERVICE_CLOCK_VERSION {
                    complete_project_functions(&tx)?;
                }
                tx.execute(
                    "INSERT INTO project_studio_schema_version (version) VALUES (?1)",
                    rusqlite::params![version],
                )?;
                tx.commit()?;
                Ok(())
            })();
            if *version == 5 {
                conn.pragma_update(None, "foreign_keys", "ON")?;
                if result.is_ok() {
                    let violation: Option<String> = conn
                        .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
                        .optional()?;
                    if let Some(table) = violation {
                        return Err(anyhow!("project registry foreign key violation in {table}"));
                    }
                }
            }
            result?;
        }
    }
    Ok(())
}

/// Ordered central-registry schema migrations. Identity columns are TEXT
/// references to core identity (app-level, no SQL FK - different DB file).
const MIGRATIONS: &[(i64, &str)] = &[
    (1, INITIAL_SCHEMA),
    (2, CENTRAL_SCHEMA_V2),
    (3, CENTRAL_SCHEMA_V3),
    (4, CENTRAL_SCHEMA_V4),
    (5, CENTRAL_SCHEMA_V5),
    (SERVICE_CLOCK_VERSION, SERVICE_CLOCK_SCHEMA),
];

/// The number of the service reports in the order of migrations. It is written
/// here and nowhere else.
const SERVICE_CLOCK_VERSION: i64 = 6;

/// When a project has to be looked at because a deadline of a service report
/// falls due. Only a hint, see `service/watch.rs`: a project without service
/// reports has no row.
const SERVICE_CLOCK_SCHEMA: &str = "
CREATE TABLE service_clock_hints (
    project_id TEXT PRIMARY KEY REFERENCES projects(project_id) ON DELETE CASCADE,
    next_check_ms INTEGER
);
CREATE INDEX idx_service_clock_hints_due ON service_clock_hints(next_check_ms);
";

/// Gives the projects that already exist the built-in functions added since.
/// Nobody holds a new function until somebody gives it.
fn complete_project_functions(conn: &Connection) -> Result<()> {
    let projects: Vec<String> = {
        let mut stmt = conn.prepare("SELECT project_id FROM projects")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for project_id in projects {
        let before = super::repository::list_functions_on(conn, &project_id)?;
        let after = super::models::completed_catalogue(before.clone());
        for (position, function) in after.iter().enumerate() {
            let known = before.get(position).map(|old| old.function_id.as_str());
            if known == Some(function.function_id.as_str()) {
                continue;
            }
            conn.execute(
                "INSERT INTO project_functions(project_id,function_id,name,description,builtin,\
                     grants_json,position) VALUES (?1,?2,?3,?4,?5,?6,\
                     (SELECT COALESCE(MAX(position),-1)+1 FROM project_functions WHERE project_id=?1))",
                rusqlite::params![
                    project_id,
                    function.function_id,
                    function.name,
                    function.description,
                    function.builtin,
                    serde_json::to_string(&function.grants)?,
                ],
            )?;
            if let Some(known) = known {
                conn.execute(
                    "UPDATE project_member_functions SET function_id=?3 \
                     WHERE project_id=?1 AND function_id=?2",
                    rusqlite::params![project_id, known, function.function_id],
                )?;
                conn.execute(
                    "DELETE FROM project_functions WHERE project_id=?1 AND function_id=?2",
                    rusqlite::params![project_id, known],
                )?;
            }
        }
    }
    Ok(())
}

const CENTRAL_SCHEMA_V5: &str = "
CREATE TABLE projects_tree (
    project_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','archived')),
    template TEXT NOT NULL DEFAULT '',
    modules_json TEXT NOT NULL DEFAULT '[\"knowledge\",\"chat\"]',
    owner_user_id TEXT NOT NULL, dir_path TEXT NOT NULL,
    schema_version_cache INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    key_prefix TEXT NOT NULL,
    parent_id TEXT REFERENCES projects(project_id),
    path TEXT NOT NULL,
    depth INTEGER NOT NULL CHECK(depth BETWEEN 1 AND 4),
    is_private INTEGER NOT NULL DEFAULT 0 CHECK(is_private IN (0,1)),
    inherit_modules INTEGER NOT NULL DEFAULT 0 CHECK(inherit_modules IN (0,1)),
    inherit_task_types INTEGER NOT NULL DEFAULT 0 CHECK(inherit_task_types IN (0,1)),
    module_disabled_json TEXT NOT NULL DEFAULT '[]',
    lifecycle TEXT NOT NULL DEFAULT 'active' CHECK(lifecycle IN ('active','ended')),
    ended_at TEXT
);
INSERT INTO projects_tree(project_id,org_id,name,description,status,template,modules_json,
    owner_user_id,dir_path,schema_version_cache,created_at,updated_at,key_prefix,path,depth)
SELECT project_id,org_id,name,description,status,template,modules_json,
    owner_user_id,dir_path,schema_version_cache,created_at,updated_at,key_prefix,
    '/' || project_id,1 FROM projects;
DROP TABLE projects;
ALTER TABLE projects_tree RENAME TO projects;
CREATE INDEX idx_projects_org_status ON projects(org_id,status);
CREATE UNIQUE INDEX idx_projects_org_key_prefix ON projects(org_id,key_prefix);
CREATE UNIQUE INDEX idx_projects_root_name ON projects(org_id,name) WHERE parent_id IS NULL;
CREATE UNIQUE INDEX idx_projects_sibling_name ON projects(org_id,parent_id,name) WHERE parent_id IS NOT NULL;
CREATE INDEX idx_projects_parent ON projects(parent_id);
CREATE INDEX idx_projects_path ON projects(org_id,path);
CREATE TABLE IF NOT EXISTS project_prefix_reservations (
    org_id TEXT NOT NULL, key_prefix TEXT NOT NULL,
    project_id TEXT NOT NULL, reserved_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY(org_id,key_prefix)
);
INSERT OR IGNORE INTO project_prefix_reservations(org_id,key_prefix,project_id)
SELECT org_id,key_prefix,project_id FROM projects;
CREATE TABLE task_index (
    project_id TEXT NOT NULL, task_id TEXT NOT NULL, org_id TEXT NOT NULL,
    revision INTEGER NOT NULL, task_key TEXT NOT NULL, task_no INTEGER NOT NULL,
    task_type TEXT NOT NULL, title TEXT NOT NULL, severity TEXT NOT NULL,
    priority TEXT NOT NULL, status TEXT NOT NULL, status_category TEXT NOT NULL,
    assigned_to TEXT NOT NULL, due_date TEXT NOT NULL, parent_task_id TEXT,
    links_json TEXT NOT NULL,
    comment_count INTEGER NOT NULL, created_by TEXT NOT NULL,
    created_at TEXT NOT NULL, updated_at TEXT NOT NULL, archived_at TEXT,
    resolution TEXT, resolution_reason TEXT,
    PRIMARY KEY(project_id,task_id)
);
CREATE INDEX idx_task_index_browse ON task_index(org_id,project_id,status,updated_at DESC);
CREATE INDEX idx_task_index_assignee ON task_index(org_id,assigned_to,status);
CREATE TABLE task_index_cursor (
    project_id TEXT PRIMARY KEY, last_revision INTEGER NOT NULL DEFAULT 0,
    observed_source_revision INTEGER NOT NULL DEFAULT 0,
    indexed_at TEXT, observed_at TEXT
);
CREATE TABLE task_type_names (
    source_project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    type_id TEXT NOT NULL, name TEXT NOT NULL,
    PRIMARY KEY(source_project_id,type_id)
);
CREATE TABLE task_type_catalogue_cursor (
    source_project_id TEXT PRIMARY KEY REFERENCES projects(project_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL
);
CREATE TABLE task_locations (
    task_id TEXT PRIMARY KEY, org_id TEXT NOT NULL,
    project_id TEXT NOT NULL, current_key TEXT NOT NULL,
    UNIQUE(org_id,current_key)
);
CREATE INDEX idx_task_locations_project ON task_locations(project_id);
CREATE TABLE task_key_aliases (
    org_id TEXT NOT NULL, alias_key TEXT NOT NULL, task_id TEXT NOT NULL,
    target_project_id TEXT NOT NULL, current_key TEXT NOT NULL,
    PRIMARY KEY(org_id,alias_key)
);
CREATE INDEX idx_task_key_aliases_task ON task_key_aliases(task_id);
CREATE TABLE task_event_aliases (
    task_id TEXT NOT NULL, origin_project_id TEXT NOT NULL, origin_event_id INTEGER NOT NULL,
    current_project_id TEXT NOT NULL, current_event_id INTEGER NOT NULL,
    PRIMARY KEY(task_id,origin_project_id,origin_event_id)
);
CREATE TABLE task_link_aliases (
    relation_id TEXT NOT NULL, origin_project_id TEXT NOT NULL,
    origin_link_id INTEGER NOT NULL, current_project_id TEXT NOT NULL,
    current_link_id INTEGER NOT NULL,
    PRIMARY KEY(origin_project_id,origin_link_id)
);
CREATE INDEX idx_task_link_aliases_relation ON task_link_aliases(relation_id);
CREATE TABLE task_relation_routes (
    relation_id TEXT PRIMARY KEY, owning_project_id TEXT NOT NULL,
    link_id INTEGER NOT NULL, source_task_id TEXT NOT NULL,target_task_id TEXT NOT NULL,
    source_project_id TEXT NOT NULL,target_project_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('related','duplicate','fs','ss','ff','sf')),
    UNIQUE(owning_project_id,link_id)
);
CREATE INDEX idx_task_relation_source ON task_relation_routes(source_task_id);
CREATE INDEX idx_task_relation_target ON task_relation_routes(target_task_id);
CREATE TABLE task_relation_admissions (
    relation_id TEXT PRIMARY KEY, owning_project_id TEXT NOT NULL,
    source_task_id TEXT NOT NULL,target_task_id TEXT NOT NULL,
    source_project_id TEXT NOT NULL,target_project_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('related','duplicate','fs','ss','ff','sf')),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_task_relation_admission_source ON task_relation_admissions(source_task_id);
CREATE INDEX idx_task_relation_admission_target ON task_relation_admissions(target_task_id);
CREATE TABLE task_relation_deletions (
    relation_id TEXT PRIMARY KEY REFERENCES task_relation_routes(relation_id),
    actor_user_id TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE task_transfer_journal (
    operation_id TEXT PRIMARY KEY, org_id TEXT NOT NULL,
    source_project_id TEXT NOT NULL, destination_project_id TEXT NOT NULL,
    actor_user_id TEXT NOT NULL, task_ids_json TEXT NOT NULL,
    consent_wider_access INTEGER NOT NULL CHECK(consent_wider_access IN (0,1)),
    phase TEXT NOT NULL CHECK(phase IN ('prepared','copied','published','cleaned')),
    sha_manifest_json TEXT NOT NULL DEFAULT '[]',
    key_map_json TEXT NOT NULL DEFAULT '{}',
    event_map_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE task_transfer_event_map (
    operation_id TEXT NOT NULL, task_id TEXT NOT NULL,
    source_project_id TEXT NOT NULL, source_event_id INTEGER NOT NULL,
    destination_event_id INTEGER NOT NULL,
    PRIMARY KEY(operation_id,task_id,source_project_id,source_event_id)
);
CREATE TABLE project_admissions (
    project_id TEXT PRIMARY KEY, operation_id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL CHECK(kind IN ('end','delete')),
    actor_user_id TEXT NOT NULL, reason TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE project_lifecycle_events (
    event_id INTEGER PRIMARY KEY AUTOINCREMENT, project_id TEXT NOT NULL,
    operation_id TEXT NOT NULL UNIQUE, actor_user_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('ended','resumed')),
    reason TEXT NOT NULL, at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE task_transfer_fences (
    task_id TEXT PRIMARY KEY, operation_id TEXT NOT NULL,
    source_project_id TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE project_import_journal (
    operation_id TEXT PRIMARY KEY, org_id TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    nodes_json TEXT NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN ('prepared','published')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE project_import_reservations (
    operation_id TEXT NOT NULL, org_id TEXT NOT NULL,
    project_id TEXT NOT NULL UNIQUE, key_prefix TEXT NOT NULL,
    name TEXT NOT NULL, parent_id TEXT,
    PRIMARY KEY(operation_id,project_id),
    UNIQUE(org_id,key_prefix)
);
";

const CENTRAL_SCHEMA_V4: &str = "
ALTER TABLE projects ADD COLUMN key_prefix TEXT NOT NULL DEFAULT '';
";

pub(crate) fn normalize_key_prefix(input: &str) -> Option<String> {
    let prefix = input.trim().to_ascii_uppercase();
    (prefix.len() >= 2
        && prefix.len() <= 8
        && prefix.as_bytes()[0].is_ascii_uppercase()
        && prefix
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
    .then_some(prefix)
}

pub(crate) fn suggest_key_prefix(name: &str) -> String {
    let mut prefix: String = name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .take(8)
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    if prefix.is_empty() || !prefix.as_bytes()[0].is_ascii_uppercase() {
        prefix.insert(0, 'P');
    }
    if prefix.len() == 1 {
        prefix.push('P');
    }
    prefix.truncate(8);
    prefix
}

pub(crate) fn reserve_key_prefix(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    name: &str,
    requested: &str,
) -> Result<String> {
    let import_reservations_exist: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='project_import_reservations')",
        [],|row| row.get(0),
    )?;
    let reserved = |candidate: &str| -> Result<bool> {
        let permanent: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM project_prefix_reservations WHERE org_id=?1 AND key_prefix=?2)",
            rusqlite::params![org_id,candidate],|row| row.get(0),
        )?;
        if permanent {
            return Ok(true);
        }
        if !import_reservations_exist {
            return Ok(false);
        }
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM project_import_reservations WHERE org_id=?1 AND key_prefix=?2)",
            rusqlite::params![org_id,candidate],|row| row.get(0),
        ).map_err(Into::into)
    };

    if !requested.trim().is_empty() {
        let prefix = normalize_key_prefix(requested)
            .ok_or_else(|| anyhow!("key prefix must match [A-Z][A-Z0-9]{{1,7}}"))?;
        if reserved(&prefix)? {
            return Err(anyhow!("key prefix already exists in organization"));
        }
        return Ok(prefix);
    }
    let base = suggest_key_prefix(name);
    for number in 1..=1_000_000 {
        let candidate = if number == 1 {
            base.clone()
        } else {
            let suffix = number.to_string();
            format!("{}{}", &base[..base.len().min(8 - suffix.len())], suffix)
        };
        if !reserved(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(anyhow!("organization has exhausted project key prefixes"))
}

fn assign_project_key_prefixes(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_prefix_reservations (
            org_id TEXT NOT NULL, key_prefix TEXT NOT NULL,
            project_id TEXT NOT NULL, reserved_at TEXT NOT NULL DEFAULT (datetime('now')),
            PRIMARY KEY(org_id,key_prefix)
        );",
    )?;
    let mut stmt = tx.prepare(
        "SELECT project_id,org_id,name FROM projects ORDER BY org_id,created_at,project_id",
    )?;
    let projects = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (project_id, org_id, name) in projects {
        let prefix = reserve_key_prefix(tx, &org_id, &name, "")?;
        tx.execute(
            "UPDATE projects SET key_prefix = ?1 WHERE project_id = ?2",
            rusqlite::params![prefix, project_id],
        )?;
        tx.execute(
            "INSERT INTO project_prefix_reservations(org_id,key_prefix,project_id) VALUES (?1,?2,?3)",
            rusqlite::params![org_id,prefix,project_id],
        )?;
    }
    tx.execute_batch(
        "CREATE UNIQUE INDEX idx_projects_org_key_prefix ON projects(org_id,key_prefix);",
    )?;
    Ok(())
}

const INITIAL_SCHEMA: &str = "
CREATE TABLE projects (
    project_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','archived')),
    template TEXT NOT NULL DEFAULT '',
    modules_json TEXT NOT NULL DEFAULT '[\"knowledge\",\"chat\"]',
    owner_user_id TEXT NOT NULL, dir_path TEXT NOT NULL,
    schema_version_cache INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(org_id, name)
);
CREATE INDEX idx_projects_org_status ON projects(org_id, status);

CREATE TABLE project_members (
    project_id TEXT NOT NULL, user_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('owner','manager','editor','tester','viewer')),
    invited_by TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (project_id, user_id)
);
CREATE INDEX idx_project_members_user ON project_members(user_id);

CREATE TABLE project_creator_grants (
    user_id TEXT PRIMARY KEY, org_id TEXT NOT NULL,
    granted_by TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_creator_grants_org ON project_creator_grants(org_id);

CREATE TABLE project_chats (
    chat_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, user_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    session_id TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_project_chats_owner ON project_chats(project_id, user_id, updated_at DESC);

CREATE TABLE notifications (
    notification_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, user_id TEXT NOT NULL,
    project_id TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL, title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '', link_json TEXT NOT NULL DEFAULT '{}',
    read_at TEXT, created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_notifications_user ON notifications(user_id, read_at, created_at DESC);
";

/// F4: denormalised "when does this project fire next" hint for the schedule
/// loop. It duplicates state that lives in each `project.db`, and it has to:
/// the pool cache holds at most 16 open per-project databases, so a loop that
/// opened every project once per tick would thrash the LRU and starve the rest
/// of the module. With the hint the tick is ONE query here, and only projects
/// that are actually due get opened. Rows are refreshed on every schedule
/// save/delete/toggle/trigger; a NULL `next_run_at` means "nothing pending"
/// and never matches the due comparison.
const CENTRAL_SCHEMA_V2: &str = "
CREATE TABLE project_schedule_hints (
    project_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    next_run_at TEXT,
    enabled_count INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_schedule_hints_due ON project_schedule_hints(next_run_at);
";

const CENTRAL_SCHEMA_V3: &str = "
DROP INDEX idx_project_members_user;
ALTER TABLE project_members RENAME TO project_members_legacy;
CREATE TABLE project_members (
    project_id TEXT NOT NULL, user_id TEXT NOT NULL,
    project_admin INTEGER NOT NULL DEFAULT 0 CHECK(project_admin IN (0,1)),
    expires_at TEXT,
    invited_by TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY(project_id, user_id),
    FOREIGN KEY(project_id) REFERENCES projects(project_id) ON DELETE CASCADE
);
CREATE INDEX idx_project_members_user ON project_members(user_id);
INSERT INTO project_members(project_id,user_id,project_admin,invited_by,created_at)
    SELECT project_id,user_id,role IN ('owner','manager'),invited_by,created_at
    FROM project_members_legacy;
INSERT OR IGNORE INTO project_members(project_id,user_id,project_admin,invited_by)
    SELECT project_id,owner_user_id,1,owner_user_id FROM projects;
UPDATE project_members SET project_admin = 1 WHERE EXISTS (
    SELECT 1 FROM projects p WHERE p.project_id = project_members.project_id
        AND p.owner_user_id = project_members.user_id
);
CREATE TABLE project_functions (
    project_id TEXT NOT NULL,
    function_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    builtin INTEGER NOT NULL DEFAULT 0 CHECK(builtin IN (0,1)),
    grants_json TEXT NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY(project_id,function_id),
    FOREIGN KEY(project_id) REFERENCES projects(project_id) ON DELETE CASCADE
);
CREATE TABLE project_member_functions (
    project_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    function_id TEXT NOT NULL,
    PRIMARY KEY(project_id,user_id,function_id),
    FOREIGN KEY(project_id,user_id) REFERENCES project_members(project_id,user_id) ON DELETE CASCADE,
    FOREIGN KEY(project_id,function_id) REFERENCES project_functions(project_id,function_id) ON DELETE CASCADE
);
CREATE TABLE project_ml_grants (
    ml_project_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    link_id TEXT NOT NULL,
    PRIMARY KEY(ml_project_id,user_id,project_id,link_id),
    FOREIGN KEY(project_id) REFERENCES projects(project_id) ON DELETE CASCADE
);
CREATE INDEX idx_project_ml_grants_link ON project_ml_grants(project_id,link_id);
";

pub(super) fn seed_project_functions(conn: &Connection, project_id: &str) -> Result<()> {
    for (position, function) in super::models::default_project_functions()
        .iter()
        .enumerate()
    {
        conn.execute(
            "INSERT INTO project_functions \
             (project_id,function_id,name,description,builtin,grants_json,position) \
             VALUES (?1,?2,?3,?4,1,?5,?6)",
            rusqlite::params![
                project_id,
                function.function_id,
                function.name,
                function.description,
                serde_json::to_string(&function.grants)?,
                position as i64
            ],
        )?;
    }
    Ok(())
}

fn migrate_project_functions(conn: &Connection) -> Result<()> {
    let projects = {
        let mut stmt = conn.prepare("SELECT project_id,owner_user_id FROM projects")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (project_id, owner_user_id) in projects {
        seed_project_functions(conn, &project_id)?;
        let members = {
            let mut stmt = conn.prepare(
                "SELECT m.user_id,COALESCE(l.role,'owner') FROM project_members m \
                 LEFT JOIN project_members_legacy l ON l.project_id=m.project_id AND l.user_id=m.user_id \
                 WHERE m.project_id=?1",
            )?;
            let rows = stmt.query_map(rusqlite::params![project_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (user_id, role) in members {
            let functions = if user_id == owner_user_id || role == "owner" {
                super::models::owner_functions(&super::models::default_project_functions())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            } else {
                vec![match role.as_str() {
                    "manager" => "pm",
                    "editor" => "developer",
                    "tester" => "tester",
                    "viewer" => "observer",
                    _ => anyhow::bail!("invalid legacy project role during migration"),
                }
                .to_string()]
            };
            for function_id in functions {
                conn.execute(
                    "INSERT INTO project_member_functions(project_id,user_id,function_id) VALUES (?1,?2,?3)",
                    rusqlite::params![project_id,user_id,function_id],
                )?;
            }
        }
    }
    conn.execute_batch("DROP TABLE project_members_legacy;")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty registry as it was before the migration `version`.
    fn registry_before(version: i64) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().expect("registry directory");
        let conn = Connection::open(dir.path().join("projects.db")).expect("registry file");
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; CREATE TABLE project_studio_schema_version(\
             version INTEGER PRIMARY KEY,applied_at TEXT NOT NULL DEFAULT (datetime('now')));",
        )
        .expect("version table");
        for (number, sql) in MIGRATIONS
            .iter()
            .take_while(|(number, _)| *number < version)
        {
            let tx = conn.unchecked_transaction().expect("migration transaction");
            tx.execute_batch(sql).expect("legacy schema");
            if *number == 3 {
                migrate_project_functions(&tx).expect("v3 function conversion");
            }
            if *number == 4 {
                assign_project_key_prefixes(&tx).expect("v4 prefix assignment");
            }
            tx.execute(
                "INSERT INTO project_studio_schema_version(version) VALUES (?1)",
                [number],
            )
            .expect("migration version");
            tx.commit().expect("legacy commit");
        }
        (dir, conn)
    }

    /// The customer's rights belong to the other party of the contract. A
    /// project from before them gets the function with nobody in it, also when
    /// it has a function of its own under the same identifier.
    #[test]
    fn an_older_project_gets_the_customer_function_with_nobody_in_it() {
        let (_dir, conn) = registry_before(SERVICE_CLOCK_VERSION);
        for project in ["plain", "own"] {
            conn.execute(
                "INSERT INTO projects(project_id,org_id,name,owner_user_id,dir_path,key_prefix,\
                 path,depth) VALUES (?1,'org',?1,'owner','/unused',?1,'/'||?1,1)",
                [project],
            )
            .expect("project");
            seed_project_functions(&conn, project).expect("functions");
            conn.execute(
                "INSERT INTO project_members(project_id,user_id,invited_by) \
                 VALUES (?1,'anna','owner')",
                [project],
            )
            .expect("member");
        }
        conn.execute(
            "DELETE FROM project_functions WHERE project_id='plain' AND function_id='customer'",
            [],
        )
        .expect("a project from before the function");
        conn.execute(
            "UPDATE project_functions SET builtin=0,name='Our client' \
             WHERE project_id='own' AND function_id='customer'",
            [],
        )
        .expect("a function of the project");
        conn.execute(
            "INSERT INTO project_member_functions(project_id,user_id,function_id) \
             VALUES ('own','anna','customer')",
            [],
        )
        .expect("a holder of it");

        run_migrations(&conn).expect("upgrade");

        for project in ["plain", "own"] {
            let functions =
                super::super::repository::list_functions_on(&conn, project).expect("catalogue");
            super::super::repository::validate_function_catalogue(&functions)
                .expect("a complete catalogue");
            let holders: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM project_member_functions \
                     WHERE project_id=?1 AND function_id='customer'",
                    [project],
                    |row| row.get(0),
                )
                .expect("holders");
            assert_eq!(holders, 0, "{project}");
        }
        let kept: String = conn
            .query_row(
                "SELECT f.name FROM project_member_functions m JOIN project_functions f \
                 USING(project_id,function_id) WHERE m.project_id='own' AND m.user_id='anna'",
                [],
                |row| row.get(0),
            )
            .expect("the function the person had");
        assert_eq!(kept, "Our client");
    }

    #[test]
    fn migration_v5_preserves_v4_project_identity_prefix_and_members() {
        let (_dir, conn) = registry_before(5);
        let org = uuid::Uuid::new_v4().to_string();
        let project = uuid::Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO projects(project_id,org_id,name,description,template,modules_json,\
             owner_user_id,dir_path,key_prefix,created_at) VALUES (?1,?2,'Legacy project',\
             'P1 description','custom','[\"tasks\"]','owner','/unused','LEG',\
             '2026-01-01 00:00:00')",
            rusqlite::params![project, org],
        )
        .expect("v4 project");
        conn.execute(
            "INSERT INTO project_members(project_id,user_id,project_admin,invited_by) \
             VALUES (?1,'owner',1,'owner')",
            [&project],
        )
        .expect("v4 owner");
        run_migrations(&conn).expect("upgrade to v5");
        let migrated: (String, String, String, String, String, String, i64) = conn
            .query_row(
                "SELECT project_id,org_id,key_prefix,description,path,owner_user_id,depth \
                 FROM projects WHERE project_id=?1",
                [&project],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .expect("migrated project");
        assert_eq!(
            migrated,
            (
                project.clone(),
                org.clone(),
                "LEG".into(),
                "P1 description".into(),
                format!("/{project}"),
                "owner".into(),
                1,
            )
        );
        let owner_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM project_members WHERE project_id=?1 AND user_id='owner' \
                 AND project_admin=1",
                [&project],
                |row| row.get(0),
            )
            .expect("owner grant");
        assert_eq!(owner_count, 1);
        run_migrations(&conn).expect("reopen v5");
        let reservation: String = conn
            .query_row(
                "SELECT project_id FROM project_prefix_reservations WHERE org_id=?1 AND key_prefix='LEG'",
                [&org],
                |row| row.get(0),
            )
            .expect("reserved original prefix");
        assert_eq!(reservation, project);
    }
}
