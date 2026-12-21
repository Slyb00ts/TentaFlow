// =============================================================================
// Plik: addon/storage_sql.rs
// Opis: Per-addon SQLite connection pool (F1a §6.5 M1.W4 TentaVision). Kazdy
//       addon dostaje wlasny plik `~/.tentaflow/addons/<addon_id>/data.db`
//       z WAL mode, foreign_keys=ON, busy_timeout=5s. Pool size 5 - wspolny
//       limit dla host functions sql_exec_v1, sql_query_v1, sql_query_one_v1,
//       sql_transaction_v1. Globalny rejestr keyed by addon_id zywie tu;
//       lifecycle (install/uninstall) wola open_addon_db / close_addon_db.
// =============================================================================

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use dashmap::DashMap;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::OpenFlags;

use super::errors::AbiError;
use super::fs_sandbox::addon_db_path;

// =============================================================================
// Stale konfiguracyjne pool
// =============================================================================

/// Liczba polaczen w pool per addon. Wartosc dobrana empirycznie: F1a addony
/// rzadko maja wiecej niz 2-3 rownoleglosci (service tick + ui_render +
/// sporadyczny event handler). 5 daje zapas bez nadmiernej rezerwacji RAM.
pub(crate) const POOL_MAX_SIZE: u32 = 5;

/// Timeout pobierania polaczenia z pool - guard przed deadlock-iem.
const POOL_GET_TIMEOUT: Duration = Duration::from_secs(10);

/// SQLite busy_timeout: jak dlugo czekac gdy inny pisarz trzyma lock.
/// 5s wystarcza WAL mode na typowy peak load (sql_exec batch +
/// ui_render lekki SELECT obok). Zapobiega `SQLITE_BUSY` w normalnym
/// uzyciu, jednoczesnie nie maskuje patologicznych deadlock-ow.
const SQLITE_BUSY_TIMEOUT_MS: i64 = 5000;

// =============================================================================
// AddonDbPool - opaque wrapper na r2d2::Pool
// =============================================================================

/// Pula polaczen SQLite dla pojedynczego addonu. Klonowanie jest tanie (Arc
/// wewnetrznie). Pool jest lazy - pierwsze `get()` otwiera plik i runuje
/// init pragmas.
#[derive(Clone)]
pub struct AddonDbPool {
    writers: Arc<parking_lot::FairMutex<()>>,
    inner: r2d2::Pool<SqliteConnectionManager>,
    /// Lowercased names of the addon's node-local tables (`[[local_table]]`),
    /// mirrored from `__tentaflow_local_tables` so the write paths classify a
    /// statement without a query. Shared by every clone of the pool.
    local_tables: Arc<parking_lot::RwLock<Arc<HashSet<String>>>>,
    /// Lowercased tables of the addon's `[[collab_store]]` that only Core
    /// writes (updates, attachments), mirrored from `__tentaflow_collab_tables`
    /// like `local_tables`.
    collab_tables: Arc<parking_lot::RwLock<Arc<HashSet<String>>>>,
    /// The addon's `[[file_store]]` declarations, mirrored from
    /// `__tentaflow_file_stores`: the write paths refuse addon writes to
    /// their tables, and replicated file bytes, the sweep and the browser
    /// read the declaration without the manifest.
    file_stores: Arc<parking_lot::RwLock<Arc<Vec<crate::addon::files::FileStoreDecl>>>>,
    /// A ZIP may outlive every document handle that contributed to it.
    /// Subscribers recheck source ACLs and tombstones on the next read.
    pub(super) file_access_changes: tokio::sync::watch::Sender<()>,
    /// Shadow tables and triggers of the schema, keyed by `PRAGMA schema_version`.
    /// Classifying a write needs them; reading them per write cost two extra
    /// queries on every statement.
    schema_names: Arc<parking_lot::RwLock<Option<Arc<SchemaNames>>>>,
}

/// Names a write classification treats specially, valid for one schema
/// version of the addon database.
pub(crate) struct SchemaNames {
    pub(crate) version: i64,
    /// Lowercased shadow tables of virtual tables (e.g. FTS5 `_data`).
    pub(crate) shadow: HashSet<String>,
    /// Persistent tables and views, excluding functions such as json_each.
    pub(crate) relations: HashSet<String>,
    /// Lowercased trigger names.
    pub(crate) triggers: HashSet<String>,
}

/// SQLite already serializes writes. Queue them before checkout so that
/// backfill cannot repeatedly win the lock while a live edit sleeps in
/// SQLite's busy handler. Readers can use the remaining WAL connections.
pub(crate) struct AddonWriter<'a> {
    connection: r2d2::PooledConnection<SqliteConnectionManager>,
    _turn: parking_lot::FairMutexGuard<'a, ()>,
}

impl std::ops::Deref for AddonWriter<'_> {
    type Target = rusqlite::Connection;

    fn deref(&self) -> &Self::Target {
        &self.connection
    }
}

impl std::ops::DerefMut for AddonWriter<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.connection
    }
}

impl AddonDbPool {
    pub(crate) fn writer(&self) -> Result<AddonWriter<'_>, AbiError> {
        let turn = self
            .writers
            .try_lock_for(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS as u64))
            .ok_or(AbiError::Timeout)?;
        Ok(AddonWriter {
            connection: self.get()?,
            _turn: turn,
        })
    }

    /// A connection of the pool, returned to it on drop. A pool that hands
    /// out none in time answers [`AbiError::Timeout`]: the node is busy, the
    /// addon's call did nothing wrong.
    pub fn get(&self) -> Result<r2d2::PooledConnection<SqliteConnectionManager>, AbiError> {
        // In r2d2 0.8.10 `get_timeout` fails only when the wait timed out.
        self.inner
            .get_timeout(POOL_GET_TIMEOUT)
            .map_err(|_| AbiError::Timeout)
    }

    /// Liczba aktualnie zaalokowanych polaczen (do testow / metryk).
    pub fn state(&self) -> r2d2::State {
        self.inner.state()
    }

    /// Node-local tables of this addon, lowercased (SQLite identifiers are
    /// case-insensitive).
    pub fn local_tables(&self) -> Arc<HashSet<String>> {
        self.local_tables.read().clone()
    }

    /// Core-written tables of the addon's `[[collab_store]]`, lowercased.
    pub fn collab_tables(&self) -> Arc<HashSet<String>> {
        self.collab_tables.read().clone()
    }

    /// The addon's `[[file_store]]` declarations.
    pub fn file_stores(&self) -> Arc<Vec<crate::addon::files::FileStoreDecl>> {
        self.file_stores.read().clone()
    }

    /// The declaration of the store named `name`.
    pub fn file_store(&self, name: &str) -> Option<crate::addon::files::FileStoreDecl> {
        self.file_stores
            .read()
            .iter()
            .find(|d| d.name == name)
            .cloned()
    }

    /// Shadow tables and triggers for the schema version `conn` sees, read from
    /// the schema only when that version changed since the last call.
    pub(crate) fn schema_names(
        &self,
        conn: &rusqlite::Connection,
    ) -> rusqlite::Result<Arc<SchemaNames>> {
        let version: i64 = conn.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
        if let Some(names) = self.schema_names.read().as_ref() {
            if names.version == version {
                return Ok(Arc::clone(names));
            }
        }
        let read_names = |sql: &str| -> rusqlite::Result<HashSet<String>> {
            let mut stmt = conn.prepare(sql)?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(names)
        };
        let names = Arc::new(SchemaNames {
            version,
            shadow: read_names("SELECT lower(name) FROM pragma_table_list WHERE type = 'shadow'")?,
            relations: read_names(
                "SELECT lower(name) FROM sqlite_schema WHERE type IN ('table', 'view')",
            )?,
            triggers: read_names("SELECT lower(name) FROM sqlite_schema WHERE type = 'trigger'")?,
        });
        *self.schema_names.write() = Some(Arc::clone(&names));
        Ok(names)
    }

    /// Replaces the declared node-local tables. The declaration lives in the
    /// addon database itself, so a replicated write arriving before the addon
    /// runtime starts (or after a restart) is classified the same way.
    pub fn set_local_tables(&self, names: &[String]) -> Result<(), AbiError> {
        let normalized: HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
        let mut conn = self.writer()?;
        let tx = conn.transaction().map_err(|e| sqlite_abi_error(&e))?;
        tx.execute("DELETE FROM __tentaflow_local_tables", [])
            .map_err(|e| sqlite_abi_error(&e))?;
        for name in &normalized {
            tx.execute(
                "INSERT INTO __tentaflow_local_tables (name) VALUES (?1)",
                [name],
            )
            .map_err(|e| sqlite_abi_error(&e))?;
        }
        tx.commit().map_err(|e| sqlite_abi_error(&e))?;
        *self.local_tables.write() = Arc::new(normalized);
        Ok(())
    }

    /// Replaces the tables only Core writes. Stored in the database for the
    /// same reason as the local tables: a replicated write may arrive before
    /// the addon runtime starts.
    pub fn set_collab_tables(&self, names: &[String]) -> Result<(), AbiError> {
        let normalized: HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
        let mut conn = self.writer()?;
        let tx = conn.transaction().map_err(|e| sqlite_abi_error(&e))?;
        tx.execute("DELETE FROM __tentaflow_collab_tables", [])
            .map_err(|e| sqlite_abi_error(&e))?;
        for name in &normalized {
            tx.execute(
                "INSERT INTO __tentaflow_collab_tables (name) VALUES (?1)",
                [name],
            )
            .map_err(|e| sqlite_abi_error(&e))?;
        }
        tx.commit().map_err(|e| sqlite_abi_error(&e))?;
        *self.collab_tables.write() = Arc::new(normalized);
        Ok(())
    }

    /// Replaces the `[[file_store]]` declarations, kept in the database for
    /// the same reason as the local tables.
    pub fn set_file_stores(
        &self,
        decls: &[crate::addon::files::FileStoreDecl],
    ) -> Result<(), AbiError> {
        let mut conn = self.writer()?;
        let tx = conn.transaction().map_err(|e| sqlite_abi_error(&e))?;
        tx.execute("DELETE FROM __tentaflow_file_stores", [])
            .map_err(|e| sqlite_abi_error(&e))?;
        for decl in decls {
            let json = serde_json::to_string(decl).map_err(|_| AbiError::Operation)?;
            tx.execute(
                "INSERT INTO __tentaflow_file_stores (name, decl_json) VALUES (?1, ?2)",
                rusqlite::params![decl.name, json],
            )
            .map_err(|e| sqlite_abi_error(&e))?;
        }
        tx.commit().map_err(|e| sqlite_abi_error(&e))?;
        *self.file_stores.write() = Arc::new(decls.to_vec());
        Ok(())
    }
}

// =============================================================================
// Globalny rejestr pool per addon
// =============================================================================

/// Mapa (org_id, addon_id) -> pool. DashMap zapewnia per-shard lock - open
/// i close dla roznych addonow nie konkuruja. Lifecycle: install_addon woła
/// `open_addon_db`, an uninstall → `close_addon_db`.
///
/// F2 P1.b - the key gained `org_id` so two tenants installing the same
/// addon_id keep isolated SQLite files (each lives under
/// `~/.tentaflow/orgs/<org_id>/addons/<addon_id>/data.db`).
fn registry() -> &'static DashMap<(String, String), AddonDbPool> {
    static REGISTRY: OnceLock<DashMap<(String, String), AddonDbPool>> = OnceLock::new();
    REGISTRY.get_or_init(DashMap::new)
}

const OPEN_LOCK_STRIPES: usize = 64;

/// Locks held while a pool is created, one stripe per hash of (org, addon).
/// Two connections switching a new file to WAL at once get an immediate
/// "database is locked" that `busy_timeout` does not wait out, so the first
/// open of a database runs once and every concurrent caller takes its pool.
/// A storage freeze takes every stripe, so no open is between its check of
/// the freeze and the publication of its pool while the freeze happens.
fn open_locks() -> &'static [parking_lot::Mutex<()>; OPEN_LOCK_STRIPES] {
    static LOCKS: OnceLock<[parking_lot::Mutex<()>; OPEN_LOCK_STRIPES]> = OnceLock::new();
    LOCKS.get_or_init(|| std::array::from_fn(|_| parking_lot::Mutex::new(())))
}

fn open_lock(key: &(String, String)) -> &'static parking_lot::Mutex<()> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    &open_locks()[(hasher.finish() as usize) % OPEN_LOCK_STRIPES]
}

/// Why a database did not serve a call, where the cause is the state of the
/// node and neither the statement, its data nor the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreOutage {
    /// A lock was not granted in time.
    Busy,
    /// The disk, the file or memory failed.
    Failing,
}

/// The outage `e` reports, `None` for an error a later attempt would repeat on
/// a healthy node. Read from SQLite's result code, never from message text.
pub(crate) fn store_outage(e: &rusqlite::Error) -> Option<StoreOutage> {
    use rusqlite::ErrorCode;
    match e.sqlite_error_code()? {
        ErrorCode::DatabaseBusy
        | ErrorCode::DatabaseLocked
        | ErrorCode::FileLockingProtocolFailed => Some(StoreOutage::Busy),
        ErrorCode::DiskFull
        | ErrorCode::SystemIoFailure
        | ErrorCode::CannotOpen
        | ErrorCode::ReadOnly
        | ErrorCode::OutOfMemory => Some(StoreOutage::Failing),
        _ => None,
    }
}

/// The code a failed SQLite call of the storage setup answers with: an outage
/// is [`AbiError::Timeout`], the database not answering, so its callers retry
/// instead of blaming the package. Guest calls never reach the setup, they
/// take the pool it opened.
pub(crate) fn sqlite_abi_error(e: &rusqlite::Error) -> AbiError {
    match store_outage(e) {
        Some(_) => AbiError::Timeout,
        None => AbiError::Operation,
    }
}

/// Otwiera (lub zwraca istniejacy) pool dla danego addona w danej organizacji.
///
/// Pierwsze wywolanie:
/// - Tworzy plik `data.db` w `addon_data_dir(org_id, addon_id)` (przez fs_sandbox).
/// - Konfiguruje pragmas: journal=WAL, foreign_keys=ON, synchronous=NORMAL,
///   temp_store=MEMORY, busy_timeout=5000ms.
/// - Buduje r2d2::Pool z max_size = POOL_MAX_SIZE.
///
/// Kolejne wywolania zwracaja sklonowany handle do tego samego pool.
///
/// Bezpieczenstwo: oba identyfikatory walidowane przez `addon_db_path` → `validate_addon_id`.
pub fn open_addon_db(org_id: &str, addon_id: &str) -> Result<AddonDbPool, AbiError> {
    if addon_storage_frozen() {
        // Migracja katalogu danych addonow w toku - pliki wlasnie sa
        // przenoszone; otwarcie poola trzymaloby uchwyt na starej sciezce.
        return Err(AbiError::Timeout);
    }
    let key = (org_id.to_string(), addon_id.to_string());
    if let Some(existing) = registry().get(&key) {
        return Ok(existing.clone());
    }
    // Ids only: the path is taken under the lock, after the freeze check, so
    // an open paused across a storage move never creates the old directory.
    crate::addon::fs_sandbox::addon_data_dir_path(org_id, addon_id)?;
    let _opening = open_lock(&key).lock();
    if addon_storage_frozen() {
        return Err(AbiError::Timeout);
    }
    if let Some(existing) = registry().get(&key) {
        return Ok(existing.clone());
    }
    // The ids passed the check above, so what fails here is the directory: the
    // disk does not take it.
    let db_path = addon_db_path(org_id, addon_id).map_err(|_| AbiError::Timeout)?;

    // The pool opens its connections concurrently on r2d2 helper threads. Switching
    // the file to WAL and running the schema DDL there made them race for the
    // exclusive lock, and SQLite answers that kind of contention with an immediate
    // "database is locked" that the busy handler never sees. The file-level setup
    // therefore runs once on a single connection before the pool exists.
    let (local_tables, collab_tables, file_stores) =
        bootstrap_addon_db(&db_path).map_err(|e| sqlite_abi_error(&e))?;

    let manager = SqliteConnectionManager::file(&db_path)
        .with_flags(OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE)
        .with_init(|conn| {
            // Busy handler first, so every later statement of the initialiser waits
            // for a lock instead of failing. Only per-connection settings remain here.
            conn.pragma_update(None, "busy_timeout", SQLITE_BUSY_TIMEOUT_MS)?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            conn.pragma_update(None, "synchronous", "NORMAL")?;
            conn.pragma_update(None, "temp_store", "MEMORY")?;
            Ok(())
        });

    #[cfg(test)]
    open_hooks::before_pool_build(&db_path);
    // r2d2 0.8's `build` fails only in `wait_for_initialization`: no
    // connection came up within the timeout. That is the node's database
    // not answering, not the package's fault.
    let inner = r2d2::Pool::builder()
        .max_size(POOL_MAX_SIZE)
        .connection_timeout(POOL_GET_TIMEOUT)
        .build(manager)
        .map_err(|_| AbiError::Timeout)?;

    let pool = AddonDbPool {
        writers: Arc::default(),
        inner,
        local_tables: Arc::new(parking_lot::RwLock::new(Arc::new(local_tables))),
        collab_tables: Arc::new(parking_lot::RwLock::new(Arc::new(collab_tables))),
        file_stores: Arc::new(parking_lot::RwLock::new(Arc::new(file_stores))),
        file_access_changes: tokio::sync::watch::Sender::new(()),
        schema_names: Arc::new(parking_lot::RwLock::new(None)),
    };
    registry().insert(key, pool.clone());
    Ok(pool)
}

/// A point where a test breaks an addon database between its file-level
/// setup and the pool's first connections.
#[cfg(test)]
pub(crate) mod open_hooks {
    use std::cell::RefCell;
    use std::path::Path;

    thread_local! {
        static BEFORE_POOL_BUILD: RefCell<Option<Box<dyn FnOnce(&Path)>>> = RefCell::new(None);
    }

    /// Runs, once, right before the pool of the next new addon database on
    /// this thread is built, with the database path.
    pub(crate) fn set_before_pool_build(hook: impl FnOnce(&Path) + 'static) {
        BEFORE_POOL_BUILD.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn before_pool_build(path: &Path) {
        if let Some(hook) = BEFORE_POOL_BUILD.with(|h| h.borrow_mut().take()) {
            hook(path);
        }
    }
}

/// One-time, file-level setup of an addon database: WAL (a property of the file,
/// not of a connection), the sync bookkeeping tables, the collaborative
/// editing state and the file store declarations. Returns the declared
/// node-local tables, the collab tables Core writes and the file stores.
fn bootstrap_addon_db(
    db_path: &std::path::Path,
) -> rusqlite::Result<(
    HashSet<String>,
    HashSet<String>,
    Vec<crate::addon::files::FileStoreDecl>,
)> {
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    conn.pragma_update(None, "busy_timeout", SQLITE_BUSY_TIMEOUT_MS)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS __tentaflow_sync_captures (
            capture_id TEXT PRIMARY KEY,
            org_id TEXT NOT NULL,
            addon_id TEXT NOT NULL,
            table_name TEXT NOT NULL,
            action TEXT NOT NULL CHECK(action IN ('insert','update','delete')),
            resource_type TEXT NOT NULL,
            resource_id TEXT NOT NULL,
            query TEXT NOT NULL,
            params_json TEXT NOT NULL,
            rows_affected INTEGER NOT NULL,
            last_insert_id INTEGER NOT NULL,
            actor_user_id TEXT NULL,
            status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','ledgered','error')),
            operation_id TEXT NULL,
            error_message TEXT NULL,
            created_at_ms INTEGER NOT NULL,
            ledgered_at_ms INTEGER NULL
        );
        CREATE INDEX IF NOT EXISTS idx_tentaflow_sync_captures_status
            ON __tentaflow_sync_captures(status, created_at_ms);
        CREATE TABLE IF NOT EXISTS __tentaflow_sync_applied (
            operation_id TEXT PRIMARY KEY,
            applied_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_sync_conflicts (
            operation_id TEXT PRIMARY KEY,
            org_id TEXT NOT NULL,
            addon_id TEXT NOT NULL,
            table_name TEXT NOT NULL,
            resource_type TEXT NOT NULL,
            resource_id TEXT NOT NULL,
            action TEXT NOT NULL,
            source_node_id TEXT NOT NULL,
            error_kind TEXT NOT NULL,
            error_message TEXT NOT NULL,
            capture_json TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','resolved','ignored','superseded')),
            created_at_ms INTEGER NOT NULL,
            resolved_at_ms INTEGER NULL,
            resolution TEXT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_tentaflow_sync_conflicts_status
            ON __tentaflow_sync_conflicts(status, created_at_ms);
        CREATE INDEX IF NOT EXISTS idx_tentaflow_sync_conflicts_resource
            ON __tentaflow_sync_conflicts(resource_type, resource_id);
        CREATE TABLE IF NOT EXISTS __tentaflow_migrations (
            name TEXT PRIMARY KEY,
            hash TEXT NOT NULL,
            applied_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_local_tables (
            name TEXT PRIMARY KEY
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_tables (
            name TEXT PRIMARY KEY
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_state (
            doc_id TEXT PRIMARY KEY,
            state BLOB NOT NULL,
            upto_rowid INTEGER NOT NULL,
            schema INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_pending (
            doc_id TEXT PRIMARY KEY,
            seq INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_clients (
            doc_id TEXT NOT NULL,
            client_id INTEGER NOT NULL,
            user_id TEXT NOT NULL,
            issued_ms INTEGER NOT NULL,
            PRIMARY KEY (doc_id, client_id)
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_receipts (
            operation BLOB PRIMARY KEY,
            request BLOB NOT NULL,
            response BLOB NOT NULL,
            created_at_ms INTEGER NOT NULL
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS __tentaflow_collab_receipts_age
            ON __tentaflow_collab_receipts(created_at_ms);
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_epochs (
            doc_id TEXT PRIMARY KEY,
            epoch INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_running (
            id INTEGER PRIMARY KEY CHECK (id = 1)
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_collab_crashes (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            crash_gen INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS __tentaflow_file_stores (
            name TEXT PRIMARY KEY,
            decl_json TEXT NOT NULL
        );",
    )?;
    let has_operation_id = conn
        .prepare("PRAGMA table_info(__tentaflow_sync_captures)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|name| name == "operation_id");
    if !has_operation_id {
        conn.execute(
            "ALTER TABLE __tentaflow_sync_captures ADD COLUMN operation_id TEXT NULL",
            [],
        )?;
    }
    let names = |sql: &str| -> rusqlite::Result<HashSet<String>> {
        conn.prepare(sql)?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect()
    };
    // An unreadable declaration fails the open: treating its table as an
    // ordinary one would let the addon write rows only Core may write.
    let file_stores = conn
        .prepare("SELECT decl_json FROM __tentaflow_file_stores ORDER BY name")?
        .query_map([], |row| {
            let json = row.get::<_, String>(0)?;
            serde_json::from_str(&json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((
        names("SELECT name FROM __tentaflow_local_tables")?,
        names("SELECT name FROM __tentaflow_collab_tables")?,
        file_stores,
    ))
}

/// Records the addon's node-local tables (`[[local_table]]`) in its database.
/// Called after the addon's migrations ran, so the tables exist when the
/// declaration starts steering the write paths.
pub fn set_addon_local_tables(
    org_id: &str,
    addon_id: &str,
    names: &[String],
) -> Result<(), AbiError> {
    open_addon_db(org_id, addon_id)?.set_local_tables(names)
}

/// Records the tables of the addon's `[[collab_store]]` that only Core
/// writes. Called before the migrations, like `set_addon_local_tables`.
pub fn set_addon_collab_tables(
    org_id: &str,
    addon_id: &str,
    names: &[String],
) -> Result<(), AbiError> {
    open_addon_db(org_id, addon_id)?.set_collab_tables(names)
}

/// Records the addon's `[[file_store]]` declarations. Called before the
/// migrations, like `set_addon_collab_tables`.
pub fn set_addon_file_stores(
    org_id: &str,
    addon_id: &str,
    decls: &[crate::addon::files::FileStoreDecl],
) -> Result<(), AbiError> {
    open_addon_db(org_id, addon_id)?.set_file_stores(decls)
}

/// Usuwa pool z rejestru dla pary (org, addon). Wszystkie polaczenia zostana
/// zamkniete gdy ich uchwyty zostana zwolnione (Arc drop). Plik `data.db`
/// NIE jest usuwany (user moze chciec backup). Czyszczenie pliku manualne.
pub fn close_addon_db(org_id: &str, addon_id: &str) {
    registry().remove(&(org_id.to_string(), addon_id.to_string()));
}

/// Drops the pools of `addon_id` in every organization, before an uninstall
/// removes their files.
pub fn close_addon_dbs(addon_id: &str) {
    registry().retain(|(_, addon), _| addon != addon_id);
}

/// Pobiera pool dla addona jezeli istnieje w rejestrze. Uzywane przez
/// host functions: SQL pool MUSI byc juz otwarty przez install_addon -
/// brak pool → blad konfiguracji (addon nie zadeklarowal [storage] sql=true
/// lub install fail).
pub fn get_addon_pool(org_id: &str, addon_id: &str) -> Option<AddonDbPool> {
    if addon_storage_frozen() {
        return None;
    }
    registry()
        .get(&(org_id.to_string(), addon_id.to_string()))
        .map(|p| p.clone())
}

/// Zamraza dostep do per-addon SQLite na czas migracji katalogu danych
/// addonow (Ustawienia → Magazyn danych). Przy `frozen=true` wszystkie poole
/// sa zrzucane z rejestru - polaczenia zamykaja sie gdy ostatnie uchwyty
/// opadna, a nowe otwarcia sa odrzucane do odmrozenia.
pub fn set_addon_storage_frozen(frozen: bool) {
    let _knowledge = super::knowledge::STORAGE.write();
    let _opens: Vec<_> = open_locks().iter().map(|lock| lock.lock()).collect();
    ADDON_STORAGE_FROZEN.store(frozen, std::sync::atomic::Ordering::SeqCst);
    if frozen {
        super::knowledge::invalidate(None);
        registry().clear();
    }
}

pub(super) fn addon_storage_frozen() -> bool {
    ADDON_STORAGE_FROZEN.load(std::sync::atomic::Ordering::SeqCst)
}

static ADDON_STORAGE_FROZEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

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

    #[test]
    fn test_open_addon_db_creates_file_with_wal_mode() {
        with_tmp_home(|| {
            let pool = open_addon_db("org-default", "wal-test").expect("open");
            let conn = pool.get().expect("connection");
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .expect("journal_mode query");
            assert_eq!(mode.to_lowercase(), "wal");
            let fk: i64 = conn
                .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .expect("foreign_keys query");
            assert_eq!(fk, 1, "foreign_keys ON");
            close_addon_db("org-default", "wal-test");
        });
    }

    #[test]
    fn test_pool_returns_connection() {
        with_tmp_home(|| {
            let pool = open_addon_db("org-default", "conn-test").expect("open");
            let conn = pool.get().expect("get connection");
            let val: i64 = conn
                .query_row("SELECT 1", [], |row| row.get(0))
                .expect("select 1");
            assert_eq!(val, 1);
            close_addon_db("org-default", "conn-test");
        });
    }

    #[test]
    fn test_two_addons_have_separate_pools_and_files() {
        with_tmp_home(|| {
            let alpha_id = super::super::fs_sandbox::unique_test_addon_id("alpha");
            let beta_id = super::super::fs_sandbox::unique_test_addon_id("beta");
            let p1 = open_addon_db("org-default", &alpha_id).expect("alpha");
            let p2 = open_addon_db("org-default", &beta_id).expect("beta");

            // Rozne pliki - utworz tabele w alpha, sprawdz ze brak jej w beta.
            {
                let c1 = p1.get().expect("c1");
                c1.execute("CREATE TABLE foo (x INTEGER)", []).unwrap();
            }
            {
                let c2 = p2.get().expect("c2");
                let count: i64 = c2
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='foo'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 0, "tabela foo widoczna tylko w alpha");
            }

            close_addon_db("org-default", &alpha_id);
            close_addon_db("org-default", &beta_id);
        });
    }

    #[test]
    fn test_close_addon_db_purges_pool() {
        with_tmp_home(|| {
            let _ = open_addon_db("org-default", "purge-test").expect("open");
            assert!(get_addon_pool("org-default", "purge-test").is_some());
            close_addon_db("org-default", "purge-test");
            assert!(
                get_addon_pool("org-default", "purge-test").is_none(),
                "pool wyczyszczony z rejestru"
            );
        });
    }

    #[test]
    fn test_concurrent_connections_from_pool() {
        with_tmp_home(|| {
            let pool = open_addon_db("org-default", "concurrent-test").expect("open");
            // Pobierz POOL_MAX_SIZE polaczen jednoczesnie - wszystkie OK.
            let conns: Vec<_> = (0..POOL_MAX_SIZE)
                .map(|_| pool.get().expect("connection"))
                .collect();
            assert_eq!(conns.len() as u32, POOL_MAX_SIZE);
            assert_eq!(pool.state().connections, POOL_MAX_SIZE);
            drop(conns);
            close_addon_db("org-default", "concurrent-test");
        });
    }

    #[test]
    fn test_concurrent_open_and_writes_never_report_locked() {
        with_tmp_home(|| {
            let id = super::super::fs_sandbox::unique_test_addon_id("locked");
            let threads: Vec<_> = (0..8)
                .map(|n| {
                    let id = id.clone();
                    std::thread::spawn(move || {
                        let pool = open_addon_db("org-default", &id).expect("open");
                        let conn = pool.get().expect("connection");
                        conn.execute_batch("CREATE TABLE IF NOT EXISTS t (n INTEGER, v INTEGER)")
                            .expect("create");
                        for v in 0..50 {
                            conn.execute("INSERT INTO t (n, v) VALUES (?1, ?2)", [n, v])
                                .expect("write must wait for the lock, not fail");
                            let _: i64 = conn
                                .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
                                .expect("read");
                        }
                    })
                })
                .collect();
            for t in threads {
                t.join().expect("worker");
            }
            let pool = open_addon_db("org-default", &id).expect("open");
            let conn = pool.get().expect("connection");
            let rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 8 * 50);
            close_addon_db("org-default", &id);
        });
    }

    /// Regression: the first open of an addon database ran its setup on
    /// every caller at once. Two connections switching the new file to WAL
    /// together get "database is locked" past `busy_timeout`, so a first call
    /// of an addon could fail for a user while another one opened it. Every
    /// concurrent first open now succeeds with the one pool of that database.
    #[test]
    fn concurrent_first_opens_share_one_pool() {
        with_tmp_home(|| {
            for _ in 0..64 {
                let id = super::super::fs_sandbox::unique_test_addon_id("first-open");
                let barrier = Arc::new(std::sync::Barrier::new(16));
                let pools: Vec<AddonDbPool> = (0..16)
                    .map(|_| {
                        let (id, barrier) = (id.clone(), barrier.clone());
                        std::thread::spawn(move || {
                            barrier.wait();
                            open_addon_db("org-default", &id)
                        })
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|t| t.join().unwrap().expect("a concurrent first open failed"))
                    .collect();
                assert!(
                    pools
                        .iter()
                        .all(|p| Arc::ptr_eq(&p.local_tables, &pools[0].local_tables)),
                    "one database got several pools"
                );
                close_addon_db("org-default", &id);
            }
        });
    }

    #[test]
    fn test_invalid_addon_id_rejected_by_open() {
        with_tmp_home(|| {
            assert!(open_addon_db("org-default", "../etc").is_err());
            assert!(open_addon_db("org-default", "with/slash").is_err());
            assert!(open_addon_db("org-default", "").is_err());
        });
    }
}
