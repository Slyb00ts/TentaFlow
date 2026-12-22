// =============================================================================
// Plik: addon/migrations.rs
// Opis: Runner migracji per-addon SQLite (F1a §6.5 M1.W4). Wczytuje
//       `*.sql` z `migrations/` w bundle addona w kolejnosci leksykograficznej,
//       liczy SHA256 tresci, sprawdza w core DB `addon_migrations_applied`
//       czy migracja byla juz zaaplikowana. Idempotent re-install: hash
//       match → skip; hash mismatch → reject (manualna podmiana wykryta).
//       Apply atomic w jednej transakcji per migracja (BEGIN; <sql>; COMMIT).
//       The same transaction records the migration in the addon database
//       itself, so a core record that failed to be written afterwards is
//       repaired instead of the SQL running twice.
//       Wpiety w `lifecycle::install` przed startem addonu - install fail
//       jesli ktorakolwiek migracja sie nie zaaplikuje.
// =============================================================================

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use regex::Regex;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use super::errors::AbiError;
use super::storage_sql::{open_addon_db, sqlite_abi_error, store_outage};
use crate::db::DbPool;

// =============================================================================
// Walidacja nazewnictwa migracji
// =============================================================================

/// Wymagany format: `NNN_name.sql` gdzie NNN to >=3 cyfry, name to lowercase
/// + cyfry + podkreslnik. Plik nie matchujacy regex jest ignorowany z warning.
fn migration_filename_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"^[0-9]{3,}_[a-z0-9_]+\.sql$").expect("migration regex stale poprawny")
    })
}

// =============================================================================
// SHA256 helper
// =============================================================================

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    hex::encode(digest)
}

fn create_table_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"(?i)\bCREATE\s+TABLE\s+(IF\s+NOT\s+EXISTS\s+)?")
            .expect("create table regex stale poprawny")
    })
}

fn create_index_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"(?i)\bCREATE\s+(UNIQUE\s+)?INDEX\s+(IF\s+NOT\s+EXISTS\s+)?")
            .expect("create index regex stale poprawny")
    })
}

fn make_create_statements_idempotent(sql: &str) -> String {
    let sql = create_table_regex().replace_all(sql, |caps: &regex::Captures<'_>| {
        if caps.get(1).is_some() {
            caps.get(0)
                .map(|m| m.as_str())
                .unwrap_or_default()
                .to_string()
        } else {
            "CREATE TABLE IF NOT EXISTS ".to_string()
        }
    });
    let sql = create_index_regex().replace_all(&sql, |caps: &regex::Captures<'_>| {
        if caps.get(2).is_some() {
            caps.get(0)
                .map(|m| m.as_str())
                .unwrap_or_default()
                .to_string()
        } else if caps.get(1).is_some() {
            "CREATE UNIQUE INDEX IF NOT EXISTS ".to_string()
        } else {
            "CREATE INDEX IF NOT EXISTS ".to_string()
        }
    });
    sql.into_owned()
}

fn is_already_exists_error(error: &str) -> bool {
    error.contains("already exists")
}

// =============================================================================
// Pojedynczy plik migracji do zaaplikowania
// =============================================================================

struct MigrationFile {
    name: String,
    full_path: PathBuf,
    sql: String,
    hash: String,
}

/// Zbiera i sortuje pliki migracji z `migrations_root`. Nieprawidlowe nazwy
/// loguje warning i pomija. Nieczytelne pliki → blad twardy (caller decyduje
/// czy install nadal kontynuuje).
fn collect_migrations(migrations_root: &Path) -> Result<Vec<MigrationFile>, AbiError> {
    if !migrations_root.exists() {
        // Brak katalogu migracji to OK - addon moze mieć `[storage] sql=true`
        // ale jeszcze nie zdefiniowal schematu. Zwroc puste.
        return Ok(Vec::new());
    }

    let mut entries: Vec<MigrationFile> = Vec::new();
    let dir = std::fs::read_dir(migrations_root).map_err(|_| AbiError::Operation)?;

    let rx = migration_filename_regex();
    for entry in dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !rx.is_match(name) {
            warn!(
                "migracja '{}' ma niepoprawna nazwe (oczekiwany format: NNN_lowercase.sql) - pomijam",
                name
            );
            continue;
        }
        let sql = std::fs::read_to_string(&path).map_err(|_| AbiError::Operation)?;
        let hash = sha256_hex(sql.as_bytes());
        entries.push(MigrationFile {
            name: name.to_string(),
            full_path: path.clone(),
            sql,
            hash,
        });
    }

    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

// =============================================================================
// Public API
// =============================================================================

/// Aplikuje wszystkie migracje per-addon. Wywolywane przez `lifecycle::install`
/// po sdk_version check, przed faktyczna aktywacja addona.
///
/// Parametry:
/// - `addon_id` - identyfikator addona (musi byc bezpieczny - walidacja w
///   fs_sandbox::validate_addon_id przy open_addon_db).
/// - `addon_version` - wersja addona z manifestu (zapis do
///   `applied_in_addon_version`).
/// - `manifest_migrations_dir` - sciezka wzgledna z manifestu (default
///   "migrations"; user-controlled - nigdy nie laczymy z hostowym path,
///   tylko z `bundle_root`).
/// - `bundle_root` - katalog bundle addona (zaufany - host go wybral).
/// - `core_db` - pula core DB do zapisu wpisow `addon_migrations_applied`.
///
/// Zwraca:
/// - `Ok(count)` z liczba ZAaplikowanych migracji (skipped przez idempotent
///   nie sa liczone). A migration the addon database already held but the core
///   record missed counts: whoever waits for the schema has not been told yet.
/// - `Err(AbiError::Operation)` przy IO failure, hash mismatch, lub SQL fail.
pub fn apply_migrations(
    addon_id: &str,
    addon_version: &str,
    manifest_migrations_dir: &str,
    bundle_root: &Path,
    core_db: &DbPool,
    org_id: &str,
) -> Result<usize, AbiError> {
    // Sciezka migracji: bundle_root + manifest_migrations_dir. Sanitizujemy
    // manifest path zeby nie wyjsc poza bundle (path traversal w manifest).
    if manifest_migrations_dir.contains("..") || manifest_migrations_dir.starts_with('/') {
        warn!(
            "addon '{}': migrations_dir='{}' zawiera path traversal lub absolute path - odrzucam",
            addon_id, manifest_migrations_dir
        );
        return Err(AbiError::Operation);
    }
    let migrations_root = bundle_root.join(manifest_migrations_dir);

    let migrations = collect_migrations(&migrations_root)?;
    if migrations.is_empty() {
        info!(
            "addon '{}': brak migracji w {:?} - schemat pusty",
            addon_id, migrations_root
        );
        return Ok(0);
    }

    // Otworz/utworz pool dla addona - bedzie potrzebny do apply.
    let pool = open_addon_db(org_id, addon_id)?;

    let mut applied_count = 0usize;
    for mig in &migrations {
        let outcome = apply_single_migration(addon_id, addon_version, mig, &pool, core_db, org_id)?;
        if outcome == ApplyOutcome::Applied {
            applied_count += 1;
        }
    }

    info!(
        "addon '{}': zaaplikowano {} migracji (z {} dostepnych w {:?})",
        addon_id,
        applied_count,
        migrations.len(),
        migrations_root
    );
    Ok(applied_count)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApplyOutcome {
    Applied,
    SkippedIdempotent,
}

fn apply_single_migration(
    addon_id: &str,
    addon_version: &str,
    mig: &MigrationFile,
    addon_pool: &super::storage_sql::AddonDbPool,
    core_db: &DbPool,
    org_id: &str,
) -> Result<ApplyOutcome, AbiError> {
    // 1. Sprawdz w core DB czy ta migracja juz byla applied.
    let prior: Option<(String, String)> = {
        // A pool that hands out no connection is an outage, not a bad package.
        let conn = core_db.read().map_err(|_| AbiError::Timeout)?;
        conn.query_row(
            "SELECT migration_hash, status FROM addon_migrations_applied \
             WHERE addon_id = ?1 AND org_id = ?2 AND migration_name = ?3",
            params![addon_id, org_id, &mig.name],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        // A record that could not be read is not a migration never applied:
        // running it blind would apply it twice.
        .map_err(|e| sqlite_abi_error(&e))?
    };
    #[cfg(test)]
    hooks::after_prior_read();

    if let Some((prior_hash, prior_status)) = prior {
        if prior_status == "success" {
            if prior_hash == mig.hash {
                // Idempotent: ta sama migracja, ten sam hash - skip.
                info!(
                    "addon '{}': migracja '{}' juz applied (hash match) - skip",
                    addon_id, mig.name
                );
                return Ok(ApplyOutcome::SkippedIdempotent);
            } else {
                // Hash mismatch: tresc migracji zmieniona PO apply - anomaly.
                warn!(
                    "addon '{}': migracja '{}' ma inny hash niz w DB (prior={} got={}) - \
                     mozliwe ze plik zmodyfikowany po apply",
                    addon_id, mig.name, prior_hash, mig.hash
                );
                return Err(AbiError::Operation);
            }
        }
        // Prior status 'failed' lub 'partial' - sprobuj ponownie (nadpisze
        // wpis przez UPSERT ponizej).
        info!(
            "addon '{}': migracja '{}' wczesniej z statusem '{}', powtarzam",
            addon_id, mig.name, prior_status
        );
    }

    // 2. Apply w transakcji per-addon SQLite (atomic).
    let start = Instant::now();
    let mut retried_idempotent = false;
    // A connection the addon's pool did not hand out says nothing about the
    // migration: it is not recorded failed, and the caller sees the timeout.
    let mut conn = addon_pool.get()?;
    let mut apply_result = run_migration_sql(&mut conn, mig, &mig.sql, "execute_batch");
    if let Err(err) = &apply_result {
        if is_already_exists_error(&err.message) {
            let idempotent_sql = make_create_statements_idempotent(&mig.sql);
            if idempotent_sql != mig.sql {
                retried_idempotent = true;
                apply_result =
                    run_migration_sql(&mut conn, mig, &idempotent_sql, "idempotent execute_batch");
            }
        }
    }
    drop(conn);
    if let Err(err) = &apply_result {
        // A lock the addon database did not grant in time or a disk that
        // failed is the node's state: the migration is neither recorded failed
        // nor blamed on the package, and the caller sees the timeout it can
        // retry.
        if err.outage {
            warn!(
                "addon '{}': migration '{}' not run, the database did not answer: {}",
                addon_id, mig.name, err.message
            );
            return Err(AbiError::Timeout);
        }
    }
    if let Ok(SqlOutcome::OtherContentHeld(held)) = &apply_result {
        warn!(
            "addon '{}': the database holds migration '{}' with another content \
             (held={} got={}), it is not run again",
            addon_id, mig.name, held, mig.hash
        );
        return Err(AbiError::Operation);
    }
    let duration_ms = start.elapsed().as_millis() as i64;

    // 3. Zapisz wynik do core DB (UPSERT - PRIMARY KEY (addon_id, migration_name)).
    let (status, error_message) = match &apply_result {
        Ok(_) => ("success", None),
        Err(e) => ("failed", Some(e.message.as_str())),
    };
    // A failure never overwrites a success another run recorded meanwhile.
    {
        let conn = core_db.write().map_err(|_| AbiError::Timeout)?;
        conn.execute(
            "INSERT INTO addon_migrations_applied \
             (addon_id, org_id, migration_name, migration_hash, applied_in_addon_version, \
              status, error_message, duration_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(addon_id, org_id, migration_name) DO UPDATE SET \
               migration_hash = excluded.migration_hash, \
               applied_at = datetime('now'), \
               applied_in_addon_version = excluded.applied_in_addon_version, \
               status = excluded.status, \
               error_message = excluded.error_message, \
               duration_ms = excluded.duration_ms \
             WHERE excluded.status = 'success' OR addon_migrations_applied.status <> 'success'",
            params![
                addon_id,
                org_id,
                &mig.name,
                &mig.hash,
                addon_version,
                status,
                error_message,
                duration_ms,
            ],
        )
        .map_err(|e| sqlite_abi_error(&e))?;
    }

    match apply_result {
        Ok(SqlOutcome::Held) => {
            info!(
                "addon '{}': migration '{}' was already in the database, its core record is repaired",
                addon_id, mig.name
            );
            Ok(ApplyOutcome::Applied)
        }
        Ok(_) => {
            info!(
                "addon '{}': migracja '{}' applied w {} ms (path={:?}, idempotent_retry={})",
                addon_id, mig.name, duration_ms, mig.full_path, retried_idempotent
            );
            Ok(ApplyOutcome::Applied)
        }
        Err(err) => {
            warn!(
                "addon '{}': migracja '{}' FAILED ({} ms): {}",
                addon_id, mig.name, duration_ms, err.message
            );
            Err(AbiError::Operation)
        }
    }
}

struct MigrationSqlError {
    message: String,
    outage: bool,
}

/// What the addon database answered to one migration.
enum SqlOutcome {
    Applied,
    /// An earlier run committed it, whatever the core record says.
    Held,
    /// An earlier run committed a migration of this name with another content;
    /// holds its hash.
    OtherContentHeld(String),
}

/// Runs one migration in a transaction of the addon database and records it
/// there, in the same commit. The core record is another file: it can miss a
/// migration this commit kept (a full disk, a crash, an uninstall that left
/// the data), and running an `ALTER TABLE` a second time fails for good.
fn run_migration_sql(
    conn: &mut rusqlite::Connection,
    mig: &MigrationFile,
    sql: &str,
    step: &str,
) -> Result<SqlOutcome, MigrationSqlError> {
    let failed = |what: &str, e: rusqlite::Error| MigrationSqlError {
        outage: store_outage(&e).is_some(),
        message: format!("{what} failed: {e}"),
    };
    let refused = |what: String| MigrationSqlError {
        outage: false,
        message: format!("a migration may not {what}"),
    };
    // IMMEDIATE, so a concurrent run of the same migration sees this one's
    // record instead of a schema it did not expect.
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| failed("BEGIN", e))?;
    let held: Option<String> = tx
        .query_row(
            "SELECT hash FROM __tentaflow_migrations WHERE name = ?1",
            [&mig.name],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| failed("migration record", e))?;
    match held {
        Some(hash) if hash == mig.hash => return Ok(SqlOutcome::Held),
        Some(hash) => return Ok(SqlOutcome::OtherContentHeld(hash)),
        None => {}
    }
    let core_schema = schema_naming_core_tables(&tx).map_err(|e| failed("schema", e))?;

    let denied = std::sync::Arc::new(parking_lot::Mutex::new(None::<String>));
    let sink = std::sync::Arc::clone(&denied);
    tx.authorizer(Some(
        move |ctx: AuthContext<'_>| match refused_in_migration(&ctx.action) {
            Some(what) => {
                sink.lock().get_or_insert(what);
                Authorization::Deny
            }
            None => Authorization::Allow,
        },
    ))
    .map_err(|e| failed("authorizer", e))?;
    // `execute_batch` runs every statement of the file: a migration may hold
    // several CREATE/INSERT statements.
    let ran = {
        let _guard = AuthorizerGuard(&tx);
        tx.execute_batch(sql)
    };
    if let Err(e) = ran {
        return Err(match denied.lock().take() {
            Some(what) => refused(what),
            None => failed(step, e),
        });
    }

    // What the authorizer is not told: the new name of a renamed table, and the
    // body of a trigger, which would run with Core's own writes as well.
    let added = schema_naming_core_tables(&tx)
        .map_err(|e| failed("schema", e))?
        .difference(&core_schema)
        .next()
        .cloned();
    if let Some((kind, name)) = added {
        return Err(refused(format!(
            "create {kind} '{name}', which names a {CORE_TABLE_PREFIX}* table"
        )));
    }

    tx.execute(
        "INSERT INTO __tentaflow_migrations (name, hash, applied_at_ms) VALUES (?1, ?2, ?3)",
        params![&mig.name, &mig.hash, crate::sync::runtime::now_ms()],
    )
    .map_err(|e| failed("migration record", e))?;
    tx.commit().map_err(|e| failed("COMMIT", e))?;
    Ok(SqlOutcome::Applied)
}

/// Takes the authorizer off the connection when dropped, on an unwind too: the
/// connection goes back to the pool, and what follows a migration writes
/// Core's own table. A failure to take it off needs no report, because that
/// write is then refused and fails the migration.
struct AuthorizerGuard<'a>(&'a rusqlite::Connection);

impl Drop for AuthorizerGuard<'_> {
    fn drop(&mut self) {
        let _ = self
            .0
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    }
}

/// Core's own tables in an addon database. Their rows decide what replicates,
/// what already applied and what an operator is shown, so no addon SQL changes
/// them or attaches code to them.
const CORE_TABLE_PREFIX: &str = "__tentaflow_";

fn names_core_table(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with(CORE_TABLE_PREFIX)
}

/// Type and name of every schema object that is, belongs to or mentions one of
/// Core's tables, keyed so that a migration adding or changing one shows.
fn schema_naming_core_tables(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<HashSet<(String, String)>> {
    conn.prepare(
        "SELECT type, name FROM sqlite_master \
         WHERE instr(lower(name || ' ' || tbl_name || ' ' || coalesce(sql, '')), ?1) > 0",
    )?
    .query_map([CORE_TABLE_PREFIX], |row| Ok((row.get(0)?, row.get(1)?)))?
    .collect()
}

/// What a migration tried that it may not do, `None` for everything else.
///
/// Dropping a trigger of a Core table stays allowed: Core has none, so it can
/// only be one an addon created before this check, and its next version may
/// remove it.
fn refused_in_migration(action: &AuthAction<'_>) -> Option<String> {
    let (what, names): (&str, [&str; 2]) = match action {
        // The transaction is the runner's: ending it early would commit a part
        // of the migration without its record.
        AuthAction::Transaction { .. } => {
            return Some("begin, commit or roll back a transaction".to_string())
        }
        // Another database file is out of the addon's own storage.
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => {
            return Some("attach or detach a database".to_string())
        }
        // The first lets plain SQL rewrite the schema past every check here,
        // the second would stay on the pooled connection.
        AuthAction::Pragma { pragma_name, .. }
            if ["writable_schema", "query_only"]
                .iter()
                .any(|name| pragma_name.eq_ignore_ascii_case(name)) =>
        {
            return Some(format!("use PRAGMA {pragma_name}"))
        }
        AuthAction::Insert { table_name }
        | AuthAction::Update { table_name, .. }
        | AuthAction::Delete { table_name } => ("write", [table_name, ""]),
        AuthAction::CreateTable { table_name }
        | AuthAction::CreateTempTable { table_name }
        | AuthAction::CreateVtable { table_name, .. } => ("create table", [table_name, ""]),
        AuthAction::CreateView { view_name } | AuthAction::CreateTempView { view_name } => {
            ("create view", [view_name, ""])
        }
        AuthAction::CreateIndex {
            index_name,
            table_name,
        }
        | AuthAction::CreateTempIndex {
            index_name,
            table_name,
        } => ("create an index on", [table_name, index_name]),
        AuthAction::CreateTrigger {
            trigger_name,
            table_name,
        }
        | AuthAction::CreateTempTrigger {
            trigger_name,
            table_name,
        } => ("create a trigger on", [table_name, trigger_name]),
        AuthAction::AlterTable { table_name, .. } => ("alter", [table_name, ""]),
        AuthAction::DropTable { table_name }
        | AuthAction::DropTempTable { table_name }
        | AuthAction::DropVtable { table_name, .. } => ("drop", [table_name, ""]),
        AuthAction::DropIndex {
            index_name,
            table_name,
        }
        | AuthAction::DropTempIndex {
            index_name,
            table_name,
        } => ("drop an index of", [table_name, index_name]),
        _ => return None,
    };
    let name = names.into_iter().find(|name| names_core_table(name))?;
    Some(format!("{what} {name}"))
}

/// A point where a test runs another migration between this one's read of
/// its record and its apply.
#[cfg(test)]
pub(crate) mod hooks {
    use std::cell::RefCell;

    thread_local! {
        static AFTER_PRIOR_READ: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs, once, right after the next migration on this thread read its
    /// record.
    pub(crate) fn set_after_prior_read(hook: impl FnOnce() + 'static) {
        AFTER_PRIOR_READ.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn after_prior_read() {
        if let Some(hook) = AFTER_PRIOR_READ.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }
}

// =============================================================================
// Testy
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tmp_home<F: FnOnce()>(f: F) {
        let _guard = super::super::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", tmp.path());
        // Also pin TENTAFLOW_HOME: tentaflow_home() prefers the repo's live
        // .runtime/ over HOME, so HOME alone would not isolate the test.
        let prev_tf = std::env::var_os("TENTAFLOW_HOME");
        std::env::set_var("TENTAFLOW_HOME", tmp.path());
        f();
        if let Some(p) = prev {
            std::env::set_var("HOME", p);
        } else {
            std::env::remove_var("HOME");
        }
        if let Some(p) = prev_tf {
            std::env::set_var("TENTAFLOW_HOME", p);
        } else {
            std::env::remove_var("TENTAFLOW_HOME");
        }
    }

    fn setup_core_db() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).expect("core db init")
    }

    fn write_migrations(dir: &Path, files: &[(&str, &str)]) {
        std::fs::create_dir_all(dir).unwrap();
        for (name, content) in files {
            std::fs::write(dir.join(name), content).unwrap();
        }
    }

    #[test]
    fn test_apply_001_init_creates_table() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[(
                    "001_init.sql",
                    "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
                )],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-init-test");
            let n = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            assert_eq!(n, 1);

            // Sprawdz tabele w per-addon DB.
            let pool = super::super::storage_sql::open_addon_db("org-default", &addon_id).unwrap();
            let conn = pool.get().unwrap();
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='items'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_apply_multiple_migrations_in_order() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            // Specjalnie napisane out-of-order na FS - runner ma sortowac.
            write_migrations(
                &mig_dir,
                &[
                    (
                        "002_add_col.sql",
                        "ALTER TABLE items ADD COLUMN ts INTEGER;",
                    ),
                    (
                        "001_init.sql",
                        "CREATE TABLE items (id INTEGER PRIMARY KEY);",
                    ),
                ],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-order-test");
            let n = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            assert_eq!(n, 2);
            let pool = super::super::storage_sql::open_addon_db("org-default", &addon_id).unwrap();
            let conn = pool.get().unwrap();
            // ts kolumna istnieje (drugi migration zaaplikowany po pierwszym).
            let info_cols: Vec<String> = conn
                .prepare("PRAGMA table_info(items)")
                .unwrap()
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect();
            assert!(info_cols.contains(&"ts".to_string()));
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_idempotent_reapply_skip() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[("001_init.sql", "CREATE TABLE x (id INTEGER);")],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-idem");
            let n1 = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            assert_eq!(n1, 1);
            let n2 = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            assert_eq!(n2, 0, "drugi run skip");
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_existing_schema_without_ledger_is_adopted() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            let sql = "CREATE TABLE items (id INTEGER PRIMARY KEY); CREATE INDEX idx_items_id ON items(id);";
            write_migrations(&mig_dir, &[("001_init.sql", sql)]);
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-adopt");
            let pool = super::super::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("addon db");
            {
                let conn = pool.get().expect("addon conn");
                conn.execute_batch(
                    "CREATE TABLE items (id INTEGER PRIMARY KEY); CREATE INDEX idx_items_id ON items(id);",
                )
                .expect("seed existing schema");
            }

            let n = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();

            assert_eq!(n, 1);
            let conn = core_db.read().unwrap();
            let (hash, status): (String, String) = conn
                .query_row(
                    "SELECT migration_hash, status FROM addon_migrations_applied \
                     WHERE addon_id=?1 AND migration_name=?2",
                    params![addon_id, "001_init.sql"],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(hash, sha256_hex(sql.as_bytes()));
            assert_eq!(status, "success");
            drop(conn);
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_hash_modification_detected_and_rejected() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[("001_init.sql", "CREATE TABLE x (id INTEGER);")],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-hash");
            apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            // Zmodyfikuj tresc migracji po apply.
            std::fs::write(
                mig_dir.join("001_init.sql"),
                "CREATE TABLE x (id INTEGER, extra TEXT);",
            )
            .unwrap();
            let res = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            );
            assert!(res.is_err(), "hash mismatch powinien byc wykryty");
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_failed_migration_rolls_back_atomic() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            // Pierwszy statement OK, drugi syntax error - caly batch ma byc rolled back.
            write_migrations(
                &mig_dir,
                &[(
                    "001_bad.sql",
                    "CREATE TABLE good (id INTEGER); CREATE TABLE bad (id, ;",
                )],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-fail");
            let res = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            );
            assert!(res.is_err());
            let pool = super::super::storage_sql::open_addon_db("org-default", &addon_id).unwrap();
            let conn = pool.get().unwrap();
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='good'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "tabela 'good' nie powinna istniec po rollback");
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_invalid_filename_ignored() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[
                    ("001_init.sql", "CREATE TABLE a (id INTEGER);"),
                    ("README.md", "ignored markdown"),
                    ("not-numbered.sql", "SELECT 1;"),
                    ("01_too_short.sql", "SELECT 1;"),
                ],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-invalid");
            let n = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            assert_eq!(n, 1, "tylko 001_init.sql zaakceptowane");
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    #[test]
    fn test_partial_fail_status_recorded() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(&mig_dir, &[("001_bad.sql", "CREATE TABL x (;")]);
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-status");
            let _ = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            );
            let conn = core_db.read().unwrap();
            let status: String = conn
                .query_row(
                    "SELECT status FROM addon_migrations_applied WHERE addon_id=?1 AND migration_name=?2",
                    params![addon_id, "001_bad.sql"],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(status, "failed");
            drop(conn);
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    /// Regression (final review, 4): a migration that waited out the busy
    /// timeout of a lock another connection held was recorded `failed` and
    /// reported as the package's fault, so the replicated write that needed
    /// it waited for a schema change that never came.
    #[test]
    fn a_migration_the_database_kept_busy_is_not_a_failure() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[("001_init.sql", "CREATE TABLE items (id INTEGER);")],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-busy");
            super::super::storage_sql::open_addon_db("org-default", &addon_id).unwrap();
            let holder = rusqlite::Connection::open(
                super::super::fs_sandbox::addon_db_path("org-default", &addon_id).unwrap(),
            )
            .unwrap();
            holder.execute_batch("BEGIN IMMEDIATE").unwrap();
            let result = apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            );
            assert_eq!(result, Err(AbiError::Timeout));
            let recorded: i64 = core_db
                .read()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM addon_migrations_applied WHERE addon_id = ?1",
                    params![addon_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(recorded, 0);
            drop(holder);
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    /// Regression (final review follow-up, E): a migration record that could
    /// not be read counted as a migration never applied, and the migration ran
    /// again.
    #[test]
    fn an_unreadable_migration_record_runs_nothing() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[("001_init.sql", "CREATE TABLE items (id INTEGER);")],
            );
            let core_db = setup_core_db();
            core_db
                .write()
                .unwrap()
                .execute_batch("DROP TABLE addon_migrations_applied")
                .unwrap();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-unreadable");
            assert!(apply_migrations(
                &addon_id,
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .is_err());
            let created: i64 = super::super::storage_sql::open_addon_db("org-default", &addon_id)
                .unwrap()
                .get()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'items'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(created, 0);
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    /// Regression (independent review, 2): two runs of one migration read
    /// its record before either applied it. The later one failed on the
    /// column the earlier one added and overwrote `success` with `failed`,
    /// so every later activation retried the ALTER and failed for good.
    #[test]
    fn a_racing_duplicate_keeps_the_migration_success() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            write_migrations(
                &bundle.path().join("migrations"),
                &[("001_add.sql", "ALTER TABLE t ADD COLUMN c TEXT;")],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-race");
            open_addon_db("org-default", &addon_id)
                .unwrap()
                .get()
                .unwrap()
                .execute("CREATE TABLE t (id INTEGER PRIMARY KEY)", [])
                .unwrap();
            let run = {
                let (addon_id, root, core_db) =
                    (addon_id.clone(), bundle.path().to_owned(), core_db.clone());
                move || {
                    apply_migrations(
                        &addon_id,
                        "0.1.0",
                        "migrations",
                        &root,
                        &core_db,
                        "org-default",
                    )
                }
            };
            let first = run.clone();
            hooks::set_after_prior_read(move || {
                assert_eq!(first().unwrap(), 1);
            });
            assert!(run().is_ok(), "the duplicate is no failure");
            let status: String = core_db
                .read()
                .unwrap()
                .query_row(
                    "SELECT status FROM addon_migrations_applied WHERE addon_id = ?1",
                    params![addon_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(status, "success");
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    /// Regression (round 8, item 3): the addon database committed a migration
    /// and the core record of it failed to be written (a full or busy core
    /// database). The next activation ran the SQL again, `ALTER TABLE ... ADD
    /// COLUMN` failed on the column it had added, and the migration and every
    /// later one were blocked for good. A core record deleted while the addon
    /// database stays (an install rolled back) ended the same way.
    #[test]
    fn a_migration_the_addon_database_holds_never_runs_twice() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            write_migrations(
                &mig_dir,
                &[
                    ("001_init.sql", "CREATE TABLE t (id INTEGER PRIMARY KEY);"),
                    ("002_add.sql", "ALTER TABLE t ADD COLUMN failures INTEGER;"),
                    ("003_next.sql", "CREATE TABLE later (id INTEGER);"),
                ],
            );
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-marker");
            let core = |sql: &str| core_db.write().unwrap().execute_batch(sql).unwrap();
            let run = || {
                apply_migrations(
                    &addon_id,
                    "0.1.0",
                    "migrations",
                    bundle.path(),
                    &core_db,
                    "org-default",
                )
            };
            core(
                "CREATE TRIGGER no_record BEFORE INSERT ON addon_migrations_applied
                 WHEN NEW.migration_name = '002_add.sql'
                 BEGIN SELECT RAISE(ABORT, 'no room'); END;",
            );
            assert!(run().is_err());
            core("DROP TRIGGER no_record;");
            // The repaired one counts, so writes waiting for its column go on.
            assert_eq!(run(), Ok(2));
            assert_eq!(run(), Ok(0));

            core("DELETE FROM addon_migrations_applied;");
            assert_eq!(run(), Ok(3));
            let recorded: i64 = core_db
                .read()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM addon_migrations_applied WHERE status = 'success'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(recorded, 3);

            core("DELETE FROM addon_migrations_applied;");
            std::fs::write(
                mig_dir.join("003_next.sql"),
                "CREATE TABLE later (id INTEGER, other TEXT);",
            )
            .unwrap();
            assert_eq!(run(), Err(AbiError::Operation));
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    /// Regression (round 8, item 4): a migration could put a trigger on, write
    /// to, alter or drop Core's own tables, and could commit the runner's
    /// transaction halfway. Each is refused as a whole, and the connection it
    /// ran on goes back to the pool without the restriction.
    #[test]
    fn a_migration_cannot_touch_core_tables_or_its_transaction() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let mig_dir = bundle.path().join("migrations");
            let core_db = setup_core_db();
            let addon_id = super::super::fs_sandbox::unique_test_addon_id("mig-core-tables");
            let pool = open_addon_db("org-default", &addon_id).unwrap();
            let schema = || -> Vec<String> {
                let conn = pool.get().unwrap();
                let mut stmt = conn
                    .prepare(
                        "SELECT type || name || coalesce(sql, '') FROM sqlite_master ORDER BY 1",
                    )
                    .unwrap();
                let rows = stmt.query_map([], |row| row.get(0)).unwrap();
                rows.collect::<Result<_, _>>().unwrap()
            };
            let run = |sql: &str| {
                write_migrations(&mig_dir, &[("001_x.sql", sql)]);
                apply_migrations(
                    &addon_id,
                    "0.1.0",
                    "migrations",
                    bundle.path(),
                    &core_db,
                    "org-default",
                )
            };
            // Left by a migration that ran before the check existed.
            pool.get()
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER old_one BEFORE INSERT ON __tentaflow_sync_conflicts
                     BEGIN SELECT RAISE(IGNORE); END;",
                )
                .unwrap();
            let before = schema();
            for refused in [
                "CREATE TRIGGER x BEFORE INSERT ON __tentaflow_sync_conflicts
                 BEGIN SELECT RAISE(IGNORE); END",
                "CREATE TEMP TRIGGER x BEFORE INSERT ON main.__tentaflow_sync_conflicts
                 BEGIN SELECT RAISE(IGNORE); END",
                "CREATE TRIGGER x AFTER INSERT ON items
                 BEGIN DELETE FROM __TentaFlow_sync_applied; END",
                "DELETE FROM __tentaflow_sync_captures",
                "INSERT INTO __tentaflow_migrations VALUES ('009_later.sql', 'x', 0)",
                "DROP TABLE __tentaflow_sync_captures",
                "DROP INDEX idx_tentaflow_sync_conflicts_status",
                "ALTER TABLE __tentaflow_sync_applied RENAME TO taken",
                "ALTER TABLE items RENAME TO __tentaflow_future",
                "CREATE TABLE __tentaflow_future (id INTEGER)",
                "CREATE VIEW __tentaflow_future AS SELECT 1",
                "CREATE INDEX x ON __tentaflow_sync_applied(applied_at_ms)",
                "PRAGMA writable_schema = ON",
                "ATTACH DATABASE ':memory:' AS other",
                "COMMIT",
                "ROLLBACK",
            ] {
                let sql = format!("CREATE TABLE items (id INTEGER); {refused};");
                assert_eq!(run(&sql), Err(AbiError::Operation), "{refused}");
                assert_eq!(schema(), before, "{refused}");
            }

            let conns: Vec<_> = (0..super::super::storage_sql::POOL_MAX_SIZE)
                .map(|_| pool.get().unwrap())
                .collect();
            for (n, conn) in conns.iter().enumerate() {
                conn.execute(
                    "INSERT INTO __tentaflow_sync_applied (operation_id, applied_at_ms) VALUES (?1, 0)",
                    [n.to_string()],
                )
                .expect("Core writes its own table");
            }
            drop(conns);
            // The way an addon gets rid of what an older version left.
            assert_eq!(run("DROP TRIGGER old_one;"), Ok(1));
            super::super::storage_sql::close_addon_db("org-default", &addon_id);
        });
    }

    /// The restrictions on migration SQL must not refuse what the bundled
    /// addons ship: a refused migration keeps the addon from starting.
    #[test]
    fn every_bundled_migration_passes_the_restrictions() {
        with_tmp_home(|| {
            let core_db = setup_core_db();
            let mut with_migrations = 0;
            for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/addons")).unwrap()
            {
                let root = entry.unwrap().path();
                let files = collect_migrations(&root.join("migrations")).unwrap().len();
                if files == 0 {
                    continue;
                }
                with_migrations += 1;
                let name = root.file_name().unwrap().to_str().unwrap();
                let addon_id = super::super::fs_sandbox::unique_test_addon_id(name);
                assert_eq!(
                    apply_migrations(
                        &addon_id,
                        "1.0.0",
                        "migrations",
                        &root,
                        &core_db,
                        "org-default"
                    ),
                    Ok(files),
                    "{name}"
                );
                super::super::storage_sql::close_addon_db("org-default", &addon_id);
            }
            assert!(with_migrations > 0);
        });
    }

    #[test]
    fn test_migrations_dir_path_traversal_rejected() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let core_db = setup_core_db();
            assert!(apply_migrations(
                "mig-trav",
                "0.1.0",
                "../etc",
                bundle.path(),
                &core_db,
                "org-default"
            )
            .is_err());
            assert!(apply_migrations(
                "mig-trav",
                "0.1.0",
                "/tmp",
                bundle.path(),
                &core_db,
                "org-default"
            )
            .is_err());
        });
    }

    #[test]
    fn test_missing_migrations_dir_is_ok() {
        with_tmp_home(|| {
            let bundle = tempfile::tempdir().unwrap();
            let core_db = setup_core_db();
            let n = apply_migrations(
                "mig-nodir",
                "0.1.0",
                "migrations",
                bundle.path(),
                &core_db,
                "org-default",
            )
            .unwrap();
            assert_eq!(n, 0);
            super::super::storage_sql::close_addon_db("org-default", "mig-nodir");
        });
    }
}
