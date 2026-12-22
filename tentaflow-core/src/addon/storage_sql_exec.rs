// =============================================================================
// File: addon/storage_sql_exec.rs - pure-async per-addon SQL exec/query
// =============================================================================
//
// Lifts the DDL guard + parameter bind + read-only enforcement + timeout
// watchdog out of `host_functions/sql.rs` into a WASM-free API. Permission
// checks remain the caller's responsibility (the WASM wrapper checks
// `sql.read` / `sql.write` against `AddonState`; flow operators check
// against the manifest before reaching here). Manifest declaration of
// `[storage] sql = true` is still verified by `acquire_pool` because it's
// a storage-level invariant, not a permission check.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine;
use regex::Regex;
use rusqlite::types::{Value as SqliteValue, ValueRef};
use rusqlite::OptionalExtension;
use serde_json::{json, Value as JsonValue};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::warn;

use crate::addon::errors::AbiError;
use crate::addon::lifecycle::parse_manifest_toml;
use crate::addon::storage_sql::{
    get_addon_pool, open_addon_db, store_outage, AddonDbPool, StoreOutage,
};
use crate::db::{repository, DbPool};
use crate::sync::ledger::{OperationId, SyncLedgerError};
use crate::sync::runtime::{self as sync_runtime, SqlWriteAction, SqlWriteCapture};
use tentaflow_sdk_spec::protocol::sql::{SqlQueryOneOutput, SqlQueryOutput, SqlValue};

const QUERY_TIMEOUT_MS: u64 = 30_000;

/// The execution budget of one statement.
fn query_timeout_ms() -> u64 {
    #[cfg(test)]
    if let Some(ms) = query_budget::get() {
        return ms;
    }
    QUERY_TIMEOUT_MS
}

/// A shorter statement budget for a test on this thread.
#[cfg(test)]
pub(crate) mod query_budget {
    use std::cell::Cell;

    thread_local! {
        static BUDGET_MS: Cell<Option<u64>> = const { Cell::new(None) };
    }

    pub(crate) fn set(ms: Option<u64>) {
        BUDGET_MS.with(|b| b.set(ms));
    }

    pub(super) fn get() -> Option<u64> {
        BUDGET_MS.with(Cell::get)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncConflictResolution {
    KeepLocal,
    Ignore,
    AcceptRemote,
}

impl SyncConflictResolution {
    fn as_str(&self) -> &'static str {
        match self {
            SyncConflictResolution::KeepLocal => "keep_local",
            SyncConflictResolution::Ignore => "ignore",
            SyncConflictResolution::AcceptRemote => "accept_remote",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncConflictRow {
    pub operation_id: String,
    pub org_id: String,
    pub addon_id: String,
    pub table_name: String,
    pub resource_type: String,
    pub resource_id: String,
    pub action: String,
    pub source_node_id: String,
    pub error_kind: String,
    pub error_message: String,
    pub status: String,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
    pub resolution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConflictResolveResult {
    pub operation_id: String,
    pub status: String,
    pub resolution: String,
    pub rows_affected: u64,
}

#[derive(Debug, Error)]
pub enum StorageSqlError {
    #[error("manifest does not declare [storage] sql = true")]
    NotDeclared,
    #[error("DDL blocked at runtime - use migrations")]
    DdlBlocked,
    #[error("query is not read-only")]
    NotReadOnly,
    #[error("internal TentaFlow table is not writable by addons")]
    InternalTableBlocked,
    /// A table of the addon's `[[collab_store]]` (document updates,
    /// attachments): only Core writes it, so every update passes the room's
    /// client-id and size checks.
    #[error("collaborative store table is written by Core only")]
    CollabTableBlocked,
    #[error("collaborative store is remote")]
    RemoteStorage,
    #[error("collaborative storage authority unknown")]
    UnknownAuthority,
    /// The metadata table of a `[[file_store]]`: Core writes every row and
    /// tombstone, the addon only reads it.
    #[error("file store table is written by Core only")]
    FileTableBlocked,
    #[error("invalid params: {0}")]
    InvalidParams(String),
    #[error("sql syntax error")]
    SqlSyntax,
    #[error("sql constraint violation")]
    SqlConstraint,
    /// A causal-ordering gap, not a data conflict: the replicated write could not
    /// be applied yet because the row it depends on does not exist. Two shapes:
    /// a FOREIGN KEY violation (missing parent row) or an UPDATE that matched no
    /// row (the INSERT that creates the target has not been replicated yet). The
    /// inbox must keep the entry retryable so a later drain applies it once the
    /// prerequisite arrives - never recorded as a sync conflict.
    #[error("replicated write deferred (missing prerequisite row): {0}")]
    OrderingGap(String),
    /// One statement touches both node-local (`[[local_table]]`) and replicated
    /// tables. Its replay on another node would read or write that node's own
    /// local data, so the addon must split it into separate statements.
    #[error("statement mixes node-local and replicated tables: {0}")]
    MixedLocalAndReplicated(String),
    /// A replicated write names a table this node declares node-local. Such a
    /// write never replicates from a node with the same declaration; it is
    /// refused, not applied and not retried.
    #[error("replicated write refused, table is node-local: {0}")]
    ReplicatedLocalTable(String),
    /// A replicated write names a table or column the local schema of the addon
    /// does not have yet (older migration, or addon not installed). The inbox
    /// keeps it pending and retries it once the addon's migrations change.
    #[error("replicated write waits for the addon schema: {0}")]
    SchemaPending(String),
    /// The write could not replicate: its sync operation would not fit one
    /// mesh message. Refused before commit so this node does not keep a row
    /// no peer will ever receive.
    #[error("write too large to replicate: {0}")]
    TooLargeToSync(String),
    /// The statement ran past its execution budget and was interrupted.
    #[error("operation timeout")]
    Timeout,
    /// The database did not grant a lock, or the pool a connection, in time:
    /// the node is busy, the statement is not at fault. Addons see the same
    /// code as [`Self::Timeout`].
    #[error("store unavailable")]
    Unavailable,
    /// The disk, the database file or memory failed under the statement.
    /// Addons see the general operation error: no time limit was passed.
    #[error("store failure: {0}")]
    StoreFailure(String),
    #[error("internal sql error: {0}")]
    Internal(String),
}

impl StorageSqlError {
    /// Whether the node's state refused the statement and not anything in it: a
    /// replicated write or a collab batch waits for the store instead of ending
    /// as a conflict or being dropped.
    pub fn is_store_outage(&self) -> bool {
        matches!(
            self,
            StorageSqlError::Unavailable
                | StorageSqlError::UnknownAuthority
                | StorageSqlError::StoreFailure(_)
        )
    }

    /// Maps to the WASM ABI error code. Used by the host wrappers to keep
    /// the existing AbiError surface stable.
    pub fn as_abi(&self) -> AbiError {
        match self {
            StorageSqlError::NotDeclared => AbiError::Permission,
            StorageSqlError::DdlBlocked => AbiError::Permission,
            StorageSqlError::NotReadOnly => AbiError::Permission,
            StorageSqlError::InternalTableBlocked => AbiError::Permission,
            StorageSqlError::CollabTableBlocked => AbiError::Permission,
            StorageSqlError::RemoteStorage | StorageSqlError::UnknownAuthority => {
                AbiError::NoAvailableTarget
            }
            StorageSqlError::FileTableBlocked => AbiError::Permission,
            StorageSqlError::InvalidParams(_) => AbiError::Operation,
            StorageSqlError::SqlSyntax => AbiError::SqlSyntax,
            StorageSqlError::SqlConstraint => AbiError::SqlConstraint,
            StorageSqlError::OrderingGap(_) => AbiError::Operation,
            StorageSqlError::MixedLocalAndReplicated(_) => AbiError::Permission,
            StorageSqlError::ReplicatedLocalTable(_) => AbiError::Operation,
            StorageSqlError::SchemaPending(_) => AbiError::Operation,
            StorageSqlError::TooLargeToSync(_) => AbiError::Operation,
            StorageSqlError::Timeout | StorageSqlError::Unavailable => AbiError::Timeout,
            StorageSqlError::StoreFailure(_) => AbiError::Operation,
            StorageSqlError::Internal(_) => AbiError::Operation,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            StorageSqlError::NotDeclared => "not_declared",
            StorageSqlError::DdlBlocked => "ddl_blocked",
            StorageSqlError::NotReadOnly => "not_write_statement",
            StorageSqlError::InternalTableBlocked => "internal_table_blocked",
            StorageSqlError::CollabTableBlocked => "collab_table_blocked",
            StorageSqlError::RemoteStorage => "collab_remote_storage",
            StorageSqlError::UnknownAuthority => "collab_authority_unknown",
            StorageSqlError::FileTableBlocked => "file_table_blocked",
            StorageSqlError::InvalidParams(_) => "invalid_params",
            StorageSqlError::SqlSyntax => "sql_syntax",
            StorageSqlError::SqlConstraint => "sql_constraint",
            StorageSqlError::OrderingGap(_) => "ordering_gap",
            StorageSqlError::MixedLocalAndReplicated(_) => "mixed_local_replicated",
            StorageSqlError::ReplicatedLocalTable(_) => "local_table_refused",
            StorageSqlError::SchemaPending(_) => "schema_pending",
            StorageSqlError::TooLargeToSync(_) => "too_large_to_sync",
            StorageSqlError::Timeout | StorageSqlError::Unavailable => "timeout",
            StorageSqlError::StoreFailure(_) => "store_failure",
            StorageSqlError::Internal(_) => "internal",
        }
    }
}

fn ddl_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"(?i)^(CREATE|ALTER|DROP|TRUNCATE|REINDEX|VACUUM|ATTACH|DETACH|PRAGMA)\b")
            .expect("ddl regex stale poprawny")
    })
}

fn read_only_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"(?i)^(SELECT|WITH|EXPLAIN)\b").expect("read-only regex stale poprawny")
    })
}

fn insert_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r#"(?i)^(?:INSERT(?:\s+OR\s+\w+)?\s+INTO|REPLACE\s+INTO)\s+["`\[]?([A-Za-z_][A-Za-z0-9_]*)["`\]]?"#)
            .expect("insert regex stale poprawny")
    })
}

fn update_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r#"(?i)^UPDATE\s+["`\[]?([A-Za-z_][A-Za-z0-9_]*)["`\]]?"#)
            .expect("update regex stale poprawny")
    })
}

fn delete_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r#"(?i)^DELETE\s+FROM\s+["`\[]?([A-Za-z_][A-Za-z0-9_]*)["`\]]?"#)
            .expect("delete regex stale poprawny")
    })
}

fn identifier_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("identifier regex stale poprawny")
    })
}

fn strip_leading_noise(q: &str) -> &str {
    let mut s = q.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = match rest.split_once('\n') {
                Some((_, after)) => after.trim_start(),
                None => "",
            };
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = match rest.split_once("*/") {
                Some((_, after)) => after.trim_start(),
                None => "",
            };
        } else {
            break;
        }
    }
    s
}

pub fn is_ddl(query: &str) -> bool {
    ddl_regex().is_match(strip_leading_noise(query))
}

pub fn is_read_only(query: &str) -> bool {
    read_only_regex().is_match(strip_leading_noise(query))
}

pub fn query_hash_short(q: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(q.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..8])
}

pub fn parse_write_action_and_table(
    query: &str,
) -> Result<(SqlWriteAction, String), StorageSqlError> {
    let q = strip_leading_noise(query);
    if let Some(caps) = insert_regex().captures(q) {
        return Ok((SqlWriteAction::Insert, caps[1].to_string()));
    }
    if let Some(caps) = update_regex().captures(q) {
        return Ok((SqlWriteAction::Update, caps[1].to_string()));
    }
    if let Some(caps) = delete_regex().captures(q) {
        return Ok((SqlWriteAction::Delete, caps[1].to_string()));
    }
    Err(StorageSqlError::NotReadOnly)
}

fn quote_identifier(identifier: &str) -> Result<String, StorageSqlError> {
    if identifier_regex().is_match(identifier) {
        Ok(format!("\"{identifier}\""))
    } else {
        Err(StorageSqlError::Internal(
            "invalid sqlite identifier".to_string(),
        ))
    }
}

fn json_to_sqlite_value(v: &JsonValue) -> Result<SqliteValue, StorageSqlError> {
    match v {
        JsonValue::Null => Ok(SqliteValue::Null),
        JsonValue::Bool(b) => Ok(SqliteValue::Integer(if *b { 1 } else { 0 })),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(SqliteValue::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(SqliteValue::Real(f))
            } else {
                Err(StorageSqlError::InvalidParams("invalid number".into()))
            }
        }
        JsonValue::String(s) => Ok(SqliteValue::Text(s.clone())),
        JsonValue::Object(obj) => {
            if let Some(JsonValue::String(b64)) = obj.get("$bytes") {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64.as_bytes())
                    .map_err(|_| StorageSqlError::InvalidParams("invalid base64".into()))?;
                Ok(SqliteValue::Blob(bytes))
            } else {
                Err(StorageSqlError::InvalidParams(
                    "unknown object shape".into(),
                ))
            }
        }
        JsonValue::Array(_) => Err(StorageSqlError::InvalidParams("array not allowed".into())),
    }
}

/// A parameter decoded from the CBOR wire, in the JSON form the write capture
/// stores and replays (`json_to_sqlite_value` reads it back): BLOB becomes
/// `{"$bytes": <base64>}`. A non-finite REAL has no JSON form and is refused.
pub fn sql_value_to_json(v: SqlValue) -> Result<JsonValue, StorageSqlError> {
    Ok(match v {
        SqlValue::Null => JsonValue::Null,
        SqlValue::Bool(b) => JsonValue::Bool(b),
        SqlValue::I64(i) => JsonValue::from(i),
        SqlValue::F64(f) => serde_json::Number::from_f64(f)
            .map(JsonValue::Number)
            .ok_or_else(|| StorageSqlError::InvalidParams("non-finite real".into()))?,
        SqlValue::String(s) => JsonValue::String(s),
        SqlValue::Bytes(b) => {
            json!({ "$bytes": base64::engine::general_purpose::STANDARD.encode(b) })
        }
    })
}

fn sqlite_value_ref_to_sql(v: ValueRef<'_>) -> SqlValue {
    match v {
        ValueRef::Null => SqlValue::Null,
        ValueRef::Integer(i) => SqlValue::I64(i),
        ValueRef::Real(f) => SqlValue::F64(f),
        ValueRef::Text(t) => SqlValue::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => SqlValue::Bytes(b.to_vec()),
    }
}

/// The SQLite code and message of `e`. A statement that does not compile
/// arrives as `SqlInputError`, whose `Display` also carries the statement's
/// text, so only the bare message may be matched on.
fn sqlite_failure(e: &rusqlite::Error) -> Option<(&rusqlite::ffi::Error, &str)> {
    match e {
        rusqlite::Error::SqliteFailure(error, msg) => Some((error, msg.as_deref().unwrap_or(""))),
        rusqlite::Error::SqlInputError { error, msg, .. } => Some((error, msg)),
        _ => None,
    }
}

/// `SQLITE_ERROR`, the code of a statement that does not compile here.
fn is_plain_sqlite_error(error: &rusqlite::ffi::Error) -> bool {
    error.extended_code & 0xff == rusqlite::ffi::SQLITE_ERROR
}

/// Classifies by SQLite's result code, never by message text: callers retry
/// what may pass later, so an error that repeats on every attempt must not
/// look like one that passes.
pub(crate) fn map_sqlite_error(e: &rusqlite::Error) -> StorageSqlError {
    use rusqlite::ErrorCode;
    match store_outage(e) {
        Some(StoreOutage::Busy) => return StorageSqlError::Unavailable,
        Some(StoreOutage::Failing) => return StorageSqlError::StoreFailure(e.to_string()),
        None => {}
    }
    if let Some((error, _)) = sqlite_failure(e) {
        return match error.code {
            ErrorCode::ConstraintViolation => StorageSqlError::SqlConstraint,
            // The watchdog cut the statement short.
            ErrorCode::OperationInterrupted => StorageSqlError::Timeout,
            // The statement is wrong or does not fit the schema.
            _ if is_plain_sqlite_error(error) => StorageSqlError::SqlSyntax,
            _ => StorageSqlError::Internal(e.to_string()),
        };
    }
    match e {
        // The statement and its parameters do not fit each other.
        rusqlite::Error::InvalidParameterCount(..)
        | rusqlite::Error::InvalidParameterName(_)
        | rusqlite::Error::ToSqlConversionFailure(_)
        | rusqlite::Error::NulError(_) => StorageSqlError::InvalidParams(e.to_string()),
        rusqlite::Error::MultipleStatement | rusqlite::Error::ExecuteReturnedResults => {
            StorageSqlError::SqlSyntax
        }
        _ => StorageSqlError::Internal(e.to_string()),
    }
}

/// Classifies a SQLite error raised while applying a REPLICATED write. Unlike
/// `map_sqlite_error` (addon-driven local writes, where every constraint is a
/// real error to surface), a FOREIGN KEY violation here means the parent row has
/// not been replicated yet - a causal-ordering gap that must stay retryable, not
/// a data conflict. Every other constraint (UNIQUE / PRIMARY KEY / CHECK /
/// NOT NULL) is a genuine conflict in the replicated payload and stays terminal.
///
/// A missing table or column is schema skew, not a bad statement: the statement
/// ran on its source, so this node's addon schema is behind (older migration,
/// or the addon is not installed here yet).
fn map_replicated_sqlite_error(e: &rusqlite::Error) -> StorageSqlError {
    if let Some((error, msg)) = sqlite_failure(e) {
        if error.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY {
            return StorageSqlError::OrderingGap(format!("foreign key not yet present: {e}"));
        }
        // SQLITE_ERROR covers schema skew and a bad statement alike; only the
        // message tells them apart. `INSERT INTO t (missing)` reports "table
        // t has no column named missing". Under any other code the words are
        // not SQLite's: a trigger's RAISE carries text of the addon.
        if is_plain_sqlite_error(error)
            && (msg.contains("no such table")
                || msg.contains("no such column")
                || msg.contains("has no column named"))
        {
            return StorageSqlError::SchemaPending(e.to_string());
        }
    }
    map_sqlite_error(e)
}

/// Where a write statement's effects belong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatementScope {
    /// Touches only node-local tables: executed, never captured.
    Local,
    /// Touches no node-local table: executed and captured for replication.
    Replicated,
}

/// One table access SQLite reported while compiling a statement.
struct TableAccess {
    /// Name as the schema spells it.
    table: String,
    /// `table`, lowercased (SQLite identifiers are case-insensitive).
    key: String,
    write: bool,
    /// Inner-most trigger, view or CTE the access comes from; `None` for the
    /// statement's own code (foreign-key actions included).
    accessor: Option<String>,
}

/// Whether a statement's own writes may reach the Core-written tables of a
/// `[[collab_store]]` or a `[[file_store]]`. Writes made by triggers are the
/// addon's migrations (a purge removing a note's updates, tombstoning its
/// attachments) and are never refused here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CollabWrites {
    Refused,
    Allowed,
}

/// A write statement compiled once, under the classifying authorizer.
struct ClassifiedWrite<'conn> {
    statement: rusqlite::Statement<'conn>,
    scope: StatementScope,
    /// The table the statement itself writes, as the schema names it. The
    /// capture records this name, never one read from the statement text,
    /// which `UPDATE OR IGNORE x` or `DELETE FROM main.x` would mislead.
    table: String,
}

fn prepare_with_accesses<'conn>(
    conn: &'conn rusqlite::Connection,
    query: &str,
    on_prepare_error: fn(&rusqlite::Error) -> StorageSqlError,
) -> Result<(rusqlite::Statement<'conn>, Vec<TableAccess>), StorageSqlError> {
    let accesses = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<TableAccess>::new()));
    let sink = std::sync::Arc::clone(&accesses);
    conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
        use rusqlite::hooks::AuthAction;
        let (table, write) = match ctx.action {
            AuthAction::Read { table_name, .. } => (table_name, false),
            AuthAction::Insert { table_name }
            | AuthAction::Delete { table_name }
            | AuthAction::Update { table_name, .. } => (table_name, true),
            _ => return rusqlite::hooks::Authorization::Allow,
        };
        sink.lock().push(TableAccess {
            table: table.to_string(),
            key: table.to_ascii_lowercase(),
            write,
            accessor: ctx.accessor.map(str::to_ascii_lowercase),
        });
        rusqlite::hooks::Authorization::Allow
    }))
    .map_err(|e| StorageSqlError::Internal(format!("authorizer: {e}")))?;
    let prepared = conn.prepare(query);
    let reset = conn
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>);
    let statement = prepared.map_err(|e| on_prepare_error(&e))?;
    reset.map_err(|e| StorageSqlError::Internal(format!("authorizer: {e}")))?;
    let accesses = std::mem::take(&mut *accesses.lock());

    Ok((statement, accesses))
}

/// SQLite resolves views, CTEs and nested SELECTs before reporting accesses.
/// Looking at the first FROM would select a CTE or json_each as the target.
pub(crate) fn proxy_tables<'a>(
    org: &str,
    addon: &str,
    queries: impl IntoIterator<Item = &'a str>,
) -> Result<std::collections::BTreeSet<(String, bool)>, StorageSqlError> {
    let pool = acquire_pool(org, addon)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    let names = pool.schema_names(&conn).map_err(|e| map_sqlite_error(&e))?;
    let mut tables = std::collections::BTreeSet::new();
    for query in queries {
        let (_, accesses) = prepare_with_accesses(&conn, query, map_sqlite_error)?;
        for access in accesses {
            if access
                .accessor
                .as_ref()
                .is_some_and(|name| names.triggers.contains(name))
            {
                continue;
            }
            if access.key.starts_with("__tentaflow_") {
                return Err(StorageSqlError::InternalTableBlocked);
            }
            if names.relations.contains(&access.key) && !names.shadow.contains(&access.key) {
                tables.insert((access.table, access.write));
            }
        }
    }
    Ok(tables)
}

/// Compiles a write statement with an authorizer that reports every table it
/// reads or writes, including subqueries, CTEs, views, `INSERT ... SELECT` and
/// the code of the triggers it fires, and classifies it from those accesses.
/// Text matching would miss all of them.
///
/// A write to Core's own `__tentaflow_*` tables is refused whether the
/// statement or one of its triggers makes it, and so is a statement's own
/// write to a `sqlite_*` table: the capture, applied, conflict and local-table
/// bookkeeping must not be forgeable by an addon or by a peer's operation.
///
/// Accesses made by a trigger are not the statement's own: trigger code runs on
/// every node that executes the statement, so a replicated statement may fire
/// triggers that maintain local tables. The reverse is refused: a local write
/// whose triggers write a replicated table would change replicated data that
/// no capture carries.
///
/// `on_prepare_error` maps a compile error (a replicated write naming a table
/// this node lacks fails here, before execution). `collab` says whether the
/// statement may itself write a `[[collab_store]]` table (rule J21).
fn prepare_write<'conn>(
    conn: &'conn rusqlite::Connection,
    pool: &AddonDbPool,
    query: &str,
    on_prepare_error: fn(&rusqlite::Error) -> StorageSqlError,
    collab: CollabWrites,
) -> Result<ClassifiedWrite<'conn>, StorageSqlError> {
    use std::collections::BTreeSet;
    let (statement, accesses) = prepare_with_accesses(conn, query, on_prepare_error)?;
    let names = pool.schema_names(conn).map_err(|e| map_sqlite_error(&e))?;
    let local_tables = pool.local_tables();
    let collab_tables = pool.collab_tables();
    let file_stores = pool.file_stores();
    // Shadow tables of a virtual table are reported beside it; the virtual
    // table itself carries the classification.
    let is_shadow = |t: &str| names.shadow.contains(t) && !local_tables.contains(t);

    // SQLite reports the statement's target before any foreign-key action it
    // cascades into, so the first own write names the target.
    let mut target: Option<&str> = None;
    let mut own_local = BTreeSet::new();
    let mut own_replicated = BTreeSet::new();
    let mut trigger_replicated_writes = BTreeSet::new();
    for access in &accesses {
        // A view or a CTE reports its own name as the accessor; only trigger
        // code is not the statement's own.
        let from_trigger = access
            .accessor
            .as_deref()
            .is_some_and(|name| names.triggers.contains(name));
        if access.write && access.key.starts_with("__tentaflow_") {
            return Err(StorageSqlError::InternalTableBlocked);
        }
        if access.key.starts_with("sqlite_") {
            if access.write && !from_trigger {
                return Err(StorageSqlError::InternalTableBlocked);
            }
            continue;
        }
        if access.key.starts_with("__tentaflow_") || is_shadow(&access.key) {
            continue;
        }
        let local = local_tables.contains(&access.key);
        if from_trigger {
            if access.write && !local {
                trigger_replicated_writes.insert(access.key.as_str());
            }
            continue;
        }
        if access.write && collab == CollabWrites::Refused {
            if collab_tables.contains(&access.key) {
                return Err(StorageSqlError::CollabTableBlocked);
            }
            if file_stores
                .iter()
                .any(|decl| decl.table.eq_ignore_ascii_case(&access.key))
            {
                return Err(StorageSqlError::FileTableBlocked);
            }
        }
        if access.write && target.is_none() {
            target = Some(access.table.as_str());
        }
        if local {
            own_local.insert(access.key.as_str());
        } else {
            own_replicated.insert(access.key.as_str());
        }
    }
    let Some(table) = target.map(str::to_string) else {
        return Err(StorageSqlError::Internal(
            "a write statement must write a table".to_string(),
        ));
    };
    let join = |set: &BTreeSet<&str>| set.iter().copied().collect::<Vec<_>>().join(", ");
    let scope = if own_local.is_empty() {
        StatementScope::Replicated
    } else if !own_replicated.is_empty() {
        return Err(StorageSqlError::MixedLocalAndReplicated(format!(
            "local [{}], replicated [{}]",
            join(&own_local),
            join(&own_replicated)
        )));
    } else if !trigger_replicated_writes.is_empty() {
        return Err(StorageSqlError::MixedLocalAndReplicated(format!(
            "write to local [{}] fires triggers writing replicated [{}]",
            join(&own_local),
            join(&trigger_replicated_writes)
        )));
    } else {
        StatementScope::Local
    };
    Ok(ClassifiedWrite {
        statement,
        scope,
        table,
    })
}

fn acquire_pool(org_id: &str, addon_id: &str) -> Result<AddonDbPool, StorageSqlError> {
    get_addon_pool(org_id, addon_id).ok_or(StorageSqlError::NotDeclared)
}

/// A query is often shorter than starting and joining an OS thread. The
/// watchdog sleeps until the earliest registered deadline or a new minimum.
type Deadline = (Instant, u64);

#[derive(Default)]
struct QueryDeadlines {
    active: parking_lot::Mutex<std::collections::BTreeMap<Deadline, rusqlite::InterruptHandle>>,
    changed: parking_lot::Condvar,
}

impl QueryDeadlines {
    fn shared() -> &'static Self {
        static WATCHDOG: OnceLock<std::sync::Arc<QueryDeadlines>> = OnceLock::new();
        WATCHDOG.get_or_init(|| {
            let deadlines = std::sync::Arc::new(Self::default());
            let worker = deadlines.clone();
            std::thread::Builder::new()
                .name("addon-sql-watchdog".into())
                .spawn(move || worker.run())
                .expect("start addon SQL watchdog");
            deadlines
        })
    }

    fn run(&self) {
        let mut active = self.active.lock();
        loop {
            let Some((&(deadline, _), _)) = active.first_key_value() else {
                self.changed.wait(&mut active);
                continue;
            };
            if deadline > Instant::now() {
                self.changed.wait_until(&mut active, deadline);
            } else if let Some((_, handle)) = active.pop_first() {
                // Drop takes the same lock before returning the connection
                // to the pool. A late interrupt cannot hit its next user.
                handle.interrupt();
            }
        }
    }
}

struct QueryTimeoutGuard(Deadline);

impl QueryTimeoutGuard {
    fn new(conn: &rusqlite::Connection, timeout_ms: u64) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let deadlines = QueryDeadlines::shared();
        let key = (
            Instant::now() + Duration::from_millis(timeout_ms),
            NEXT.fetch_add(1, Ordering::Relaxed),
        );
        let handle = conn.get_interrupt_handle();
        let mut active = deadlines.active.lock();
        let earliest = active
            .first_key_value()
            .is_none_or(|(first, _)| key < *first);
        active.insert(key, handle);
        if earliest {
            deadlines.changed.notify_one();
        }
        Self(key)
    }
}

impl Drop for QueryTimeoutGuard {
    fn drop(&mut self) {
        // Removing the earliest deadline cannot make the next one earlier.
        QueryDeadlines::shared().active.lock().remove(&self.0);
    }
}

// =============================================================================
// Public pure-async surface - flow_runtime operators wolają bezposrednio.
// Permission check (sql.read / sql.write) jest odpowiedzialnoscia callera.
// =============================================================================

/// A user statement is authorized before it waits for the addon writer.
/// Internal operations with no sync policy decision carry no epoch.
#[derive(Default)]
pub struct SqlWriteContext<'a> {
    pub user_id: Option<String>,
    pub(crate) policy: Option<(&'a DbPool, u64)>,
}

fn commit_statement(
    org_id: &str,
    policy: Option<(&DbPool, u64)>,
    tx: rusqlite::Transaction<'_>,
) -> Result<(), StorageSqlError> {
    match policy {
        Some((db, epoch)) => commit_at_epoch(db, org_id, epoch, tx),
        None => tx.commit().map_err(|e| map_sqlite_error(&e)),
    }
}

/// The addon writer is acquired first. No addon pool lookup, WASM call,
/// or other Core lock may occur between checking the epoch and COMMIT.
pub(crate) fn commit_at_epoch(
    db: &DbPool,
    org_id: &str,
    expected: u64,
    tx: rusqlite::Transaction<'_>,
) -> Result<(), StorageSqlError> {
    let writer = db.write().map_err(|_| StorageSqlError::UnknownAuthority)?;
    let current = repository::read_sync_permission_epoch_with_conn(&writer, org_id)
        .map_err(|_| StorageSqlError::UnknownAuthority)?;
    if current != expected {
        return Err(StorageSqlError::UnknownAuthority);
    }
    tx.commit().map_err(|e| map_sqlite_error(&e))?;
    drop(writer);
    Ok(())
}

/// DML (INSERT/UPDATE/DELETE). Returns `(rows_affected, last_insert_id)`.
pub fn exec_for_addon(
    org_id: &str,
    addon_id: &str,
    query: &str,
    params: &[JsonValue],
    context: Option<SqlWriteContext<'_>>,
) -> Result<(u64, i64), StorageSqlError> {
    let context = context.unwrap_or_default();
    if is_ddl(query) {
        return Err(StorageSqlError::DdlBlocked);
    }
    let (action, _) = parse_write_action_and_table(query)?;
    let pool = acquire_pool(org_id, addon_id)?;
    let sqlite_params: Vec<SqliteValue> = params
        .iter()
        .map(json_to_sqlite_value)
        .collect::<Result<_, _>>()?;
    let mut conn = pool.writer().map_err(abi_to_storage)?;
    let _timeout = QueryTimeoutGuard::new(&conn, query_timeout_ms());
    // IMMEDIATE: `prepare_write` reads the schema before the write, so a
    // deferred transaction would hold a read snapshot, and once another
    // connection commits in between, the upgrade to a writer fails with
    // SQLITE_BUSY at once - busy_timeout does not apply to a stale snapshot.
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| map_sqlite_error(&e))?;
    let (rows, scope, table_name) = {
        let mut write = prepare_write(&tx, &pool, query, map_sqlite_error, CollabWrites::Refused)?;
        let rows = write
            .statement
            .execute(rusqlite::params_from_iter(sqlite_params.iter()))
            .map_err(|e| {
                warn!("storage_sql_exec: {}", e);
                map_sqlite_error(&e)
            })?;
        (rows, write.scope, write.table)
    };
    let last_id = tx.last_insert_rowid();
    if scope == StatementScope::Local {
        commit_statement(org_id, context.policy, tx)?;
        return Ok((rows as u64, last_id));
    }
    let capture = build_capture(
        org_id,
        addon_id,
        &table_name,
        action,
        query,
        params,
        rows as u64,
        last_id,
        context.user_id,
    )?;
    insert_capture(&tx, &capture)?;
    commit_statement(org_id, context.policy, tx)?;
    if rows > 0 {
        notify_file_access(&pool, std::slice::from_ref(&capture));
    }
    drop(_timeout);
    drop(conn);
    publish_capture(&pool, &capture);
    Ok((rows as u64, last_id))
}

/// SELECT - every row; `limit` caps the rows read (None = no cap).
pub fn query_for_addon(
    org_id: &str,
    addon_id: &str,
    query: &str,
    params: &[JsonValue],
    limit: Option<usize>,
) -> Result<SqlQueryOutput, StorageSqlError> {
    if is_ddl(query) || !is_read_only(query) {
        return Err(StorageSqlError::NotReadOnly);
    }
    let pool = acquire_pool(org_id, addon_id)?;
    let params: Vec<SqliteValue> = params
        .iter()
        .map(json_to_sqlite_value)
        .collect::<Result<_, _>>()?;
    let conn = pool.get().map_err(abi_to_storage)?;
    let _timeout = QueryTimeoutGuard::new(&conn, query_timeout_ms());

    let stmt = conn.prepare(query).map_err(|e| map_sqlite_error(&e))?;
    if !stmt.readonly() {
        return Err(StorageSqlError::NotReadOnly);
    }
    let mut stmt = stmt;
    let columns: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let col_count = stmt.column_count();

    let mut rows = stmt
        .query(rusqlite::params_from_iter(params.iter()))
        .map_err(|e| map_sqlite_error(&e))?;
    let mut out: Vec<Vec<SqlValue>> = Vec::new();
    while let Some(row) = rows.next().map_err(|e| map_sqlite_error(&e))? {
        let mut cells = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let v = row.get_ref(i).map_err(|e| map_sqlite_error(&e))?;
            cells.push(sqlite_value_ref_to_sql(v));
        }
        out.push(cells);
        if limit.is_some_and(|max| out.len() >= max) {
            break;
        }
    }
    Ok(SqlQueryOutput { columns, rows: out })
}

/// SELECT returning the first row, if any.
pub fn query_one_for_addon(
    org_id: &str,
    addon_id: &str,
    query: &str,
    params: &[JsonValue],
) -> Result<SqlQueryOneOutput, StorageSqlError> {
    let full = query_for_addon(org_id, addon_id, query, params, Some(1))?;
    Ok(SqlQueryOneOutput {
        row: full.rows.into_iter().next(),
    })
}

/// Atomic batch DML. Returns total `rows_affected`.
pub fn transaction_for_addon(
    org_id: &str,
    addon_id: &str,
    statements: &[(String, Vec<JsonValue>)],
    context: Option<SqlWriteContext<'_>>,
) -> Result<i64, StorageSqlError> {
    let statements: Vec<TxStatement<'_>> = statements
        .iter()
        .map(|(query, params)| TxStatement {
            query,
            params,
            collab: CollabWrites::Refused,
            insert_into: None,
            actor: None,
            skip_check: None,
        })
        .collect();
    let context = context.unwrap_or_default();
    run_transaction(
        org_id,
        addon_id,
        &statements,
        None,
        context.user_id,
        context.policy,
    )
}

/// One write of [`transaction_for_collab`], captured with `actor` as its
/// author (the transaction's actor when `None`).
pub(crate) struct CollabStatement {
    pub query: String,
    pub params: Vec<JsonValue>,
    pub actor: Option<String>,
    /// For an `INSERT OR IGNORE` keyed by a digest: a query (and its
    /// parameters) answering whether the row that made it change nothing is
    /// the one it would have written; otherwise the transaction fails.
    pub skip_check: Option<(String, Vec<JsonValue>)>,
}

pub(crate) struct CollabTarget<'a> {
    pub key: &'a crate::collab::RoomKey,
    pub decl: &'a crate::collab::CollabStoreDecl,
    pub materialize: bool,
    pub guard: Option<crate::collab::store::WriteGuard<'a>>,
}

/// Core's write into the tables only Core writes: the updates of a
/// `[[collab_store]]` Core accepted for one document, a bounded migration
/// batch sharing an unpartitioned store at a verified epoch, or the
/// metadata rows and tombstones of a `[[file_store]]`, captured and
/// replicated with each statement's author as actor (several authors'
/// updates are stored together when one builds on another). `create_row` is the addon's own statement creating
/// the document's parent row; it runs first, with the addon's rights, and
/// must be an `INSERT` whose target is `parent_table`. Document writes validate their target inside
/// the transaction, including the physical key of a newly inserted parent.
pub(crate) fn transaction_for_collab(
    org_id: &str,
    addon_id: &str,
    create_row: Option<(&str, &[JsonValue], &str)>,
    statements: &[CollabStatement],
    target: Option<CollabTarget<'_>>,
    actor_user_id: Option<String>,
) -> Result<i64, StorageSqlError> {
    let mut all = Vec::with_capacity(statements.len() + 1);
    if let Some((query, params, parent_table)) = create_row {
        all.push(TxStatement {
            query,
            params,
            collab: CollabWrites::Refused,
            insert_into: Some(parent_table),
            actor: None,
            skip_check: None,
        });
    }
    all.extend(statements.iter().map(|s| {
        TxStatement {
            query: &s.query,
            params: &s.params,
            collab: CollabWrites::Allowed,
            insert_into: None,
            actor: s.actor.as_deref(),
            skip_check: s
                .skip_check
                .as_ref()
                .map(|(q, p)| (q.as_str(), p.as_slice())),
        }
    }));
    run_transaction(org_id, addon_id, &all, target, actor_user_id, None)
}

/// One statement of [`run_transaction`].
struct TxStatement<'a> {
    query: &'a str,
    params: &'a [JsonValue],
    collab: CollabWrites,
    /// The statement must be an `INSERT` into this replicated table.
    insert_into: Option<&'a str>,
    /// Captured with this actor instead of the transaction's.
    actor: Option<&'a str>,
    /// See [`CollabStatement::skip_check`].
    skip_check: Option<(&'a str, &'a [JsonValue])>,
}

fn run_transaction(
    org_id: &str,
    addon_id: &str,
    statements: &[TxStatement<'_>],
    target: Option<CollabTarget<'_>>,
    actor_user_id: Option<String>,
    policy: Option<(&DbPool, u64)>,
) -> Result<i64, StorageSqlError> {
    let mut actions = Vec::with_capacity(statements.len());
    for statement in statements {
        if is_ddl(statement.query) {
            return Err(StorageSqlError::DdlBlocked);
        }
        actions.push(parse_write_action_and_table(statement.query)?.0);
    }
    let pool = acquire_pool(org_id, addon_id)?;
    let waiting = crate::services::pipeline_rate::timer("addon.transaction_wait", addon_id);
    let mut conn = pool.writer().map_err(abi_to_storage)?;
    drop(waiting);
    let holding = crate::services::pipeline_rate::timer("addon.transaction", addon_id);
    let _timeout = QueryTimeoutGuard::new(&conn, query_timeout_ms());
    // BEGIN IMMEDIATE (nie domyslny DEFERRED): bierze write-lock juz na starcie tx, wiec
    // dwie rownolegle transakcje tej instancji serializuja sie OD POCZATKU, a nie dopiero
    // na pierwszym zapisie. To jest fundament exactly-once aktywacji w reconcile_schemas:
    // warunkowany enqueue (INSERT ... WHERE EXISTS active=0) i warunkowany flip
    // (UPDATE ... WHERE active=0) drugiego reconcile widza juz active=1 i nie powtarzaja
    // materializacji. Bez IMMEDIATE oba reconcile czytalyby active=0 przed kolizja.
    let mut tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| map_sqlite_error(&e))?;
    tx.set_drop_behavior(rusqlite::DropBehavior::Rollback);
    let mut total: i64 = 0;
    let mut captures = Vec::with_capacity(statements.len());
    // BEGIN IMMEDIATE keeps the schema and trigger set fixed for this
    // transaction. Reuse an exact statement only with its original access
    // mode. Nothing compiled for a Core write escapes to addon SQL.
    const MAX_PREPARED: usize = 32;
    let mut prepared = std::collections::HashMap::new();
    for (statement, action) in statements.iter().zip(actions) {
        let params: Vec<SqliteValue> = statement
            .params
            .iter()
            .map(json_to_sqlite_value)
            .collect::<Result<_, _>>()?;
        let (n, scope, table_name) = {
            use std::collections::hash_map::Entry;
            let key = (statement.query, statement.collab);
            if prepared.len() == MAX_PREPARED && !prepared.contains_key(&key) {
                prepared.clear();
            }
            let write = match prepared.entry(key) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(prepare_write(
                    &tx,
                    &pool,
                    statement.query,
                    map_sqlite_error,
                    statement.collab,
                )?),
            };
            if let Some(parent) = statement.insert_into {
                if !matches!(action, SqlWriteAction::Insert)
                    || write.scope != StatementScope::Replicated
                    || !write.table.eq_ignore_ascii_case(parent)
                {
                    return Err(StorageSqlError::InvalidParams(format!(
                        "create_row must insert into {parent}"
                    )));
                }
            }
            let n = write
                .statement
                .execute(rusqlite::params_from_iter(params.iter()))
                .map_err(|e| map_sqlite_error(&e))?;
            write.statement.clear_bindings();
            (n, write.scope, write.table.as_str())
        };
        if n == 0 {
            if let Some((query, params)) = statement.skip_check {
                let params: Vec<SqliteValue> = params
                    .iter()
                    .map(json_to_sqlite_value)
                    .collect::<Result<_, _>>()?;
                let same: bool = tx
                    .query_row(query, rusqlite::params_from_iter(params.iter()), |row| {
                        row.get(0)
                    })
                    .map_err(|e| map_sqlite_error(&e))?;
                if !same {
                    return Err(StorageSqlError::InvalidParams(
                        "row id already holds another document's update".into(),
                    ));
                }
            }
        }
        total += n as i64;
        let last_id = tx.last_insert_rowid();
        if let (Some(_), Some(target)) = (statement.insert_into, target.as_ref()) {
            let parent = crate::collab::store::parent_rowid(&tx, target.decl, &target.key.doc_id)
                .map_err(|_| StorageSqlError::UnknownAuthority)?;
            if parent.is_none() || n > 1 || (n == 1 && parent != Some(last_id)) {
                return Err(StorageSqlError::InvalidParams(
                    "create_row must target this document".into(),
                ));
            }
        }
        if scope == StatementScope::Local {
            continue;
        }
        let capture = build_capture(
            org_id,
            addon_id,
            table_name,
            action,
            statement.query,
            statement.params,
            n as u64,
            last_id,
            statement
                .actor
                .map(str::to_string)
                .or_else(|| actor_user_id.clone()),
        )?;
        insert_capture(&tx, &capture)?;
        captures.push(capture);
    }
    drop(prepared);
    if let Some(target) = target {
        use crate::collab::store::WriteGuard;
        let _writer;
        let epoch = match target.guard {
            Some(WriteGuard::Apply(receipt, response)) => {
                receipt.insert(&tx, response)?;
                Some(receipt.authorization_epoch)
            }
            Some(WriteGuard::Session(epoch)) => Some(epoch),
            Some(WriteGuard::Backfill { epoch, other_docs }) => {
                for id in other_docs {
                    mark_materialization_pending(&tx, id)?;
                }
                Some(epoch)
            }
            Some(WriteGuard::Archive(stamp)) => {
                Some(stamp.epoch().ok_or(StorageSqlError::CollabTableBlocked)?)
            }
            Some(WriteGuard::Live(handle, epoch)) => {
                _writer = handle
                    .hold_open()
                    .filter(|_| handle.can_write())
                    .ok_or(StorageSqlError::CollabTableBlocked)?;
                epoch
            }
            None => None,
        };
        if target.materialize {
            mark_materialization_pending(&tx, &target.key.doc_id)?;
        }
        // Check after BEGIN IMMEDIATE and the parent INSERT. A refusal rolls
        // back the document, its pending flag and all unpublished captures.
        crate::collab::store::commit_local(target.key, target.decl, tx, epoch)?;
    } else {
        commit_statement(org_id, policy, tx)?;
    }
    if total > 0 {
        notify_file_access(&pool, &captures);
    }
    // Ledger work can wait on a different database. Release the addon
    // writer first. Committed captures are durable even across a crash.
    drop(_timeout);
    drop(conn);
    drop(holding);
    for capture in captures {
        publish_capture(&pool, &capture);
    }
    Ok(total)
}

pub fn apply_replicated_write(
    capture: &SqlWriteCapture,
    operation_id: OperationId,
) -> Result<u64, StorageSqlError> {
    apply_replicated_write_with_resolution(capture, operation_id, false)
}

fn apply_replicated_write_with_resolution(
    capture: &SqlWriteCapture,
    operation_id: OperationId,
    accept_remote: bool,
) -> Result<u64, StorageSqlError> {
    let rows = apply_replicated_statement(capture, operation_id, accept_remote)?;
    if rows > 0 {
        super::knowledge::replicated(
            &capture.org_id,
            &capture.addon_id,
            crate::collab::hooks::updated_doc(capture).as_deref(),
        );
    }
    // A collab store learns of the write after it committed and its
    // connection went back to the pool: a replicated update row reaches the
    // open room of its document now, and the addon re-checks who may keep
    // a handle.
    if rows > 0
        && get_addon_pool(&capture.org_id, &capture.addon_id)
            .is_some_and(|pool| !pool.collab_tables().is_empty())
    {
        crate::collab::hooks::after_replicated_write(capture, rows);
    }
    Ok(rows)
}

fn apply_replicated_statement(
    capture: &SqlWriteCapture,
    operation_id: OperationId,
    accept_remote: bool,
) -> Result<u64, StorageSqlError> {
    if is_ddl(&capture.query) {
        return Err(StorageSqlError::DdlBlocked);
    }
    let (action, _) = parse_write_action_and_table(&capture.query)?;
    if action.as_str() != capture.action.as_str() {
        return Err(StorageSqlError::Internal(
            "replicated capture metadata mismatch".to_string(),
        ));
    }
    let pool = open_addon_db(&capture.org_id, &capture.addon_id).map_err(abi_to_storage)?;
    // A file row changes under the file store's instance lock, as a local
    // commit does: a commit reads back its own outcome and takes back only
    // its own write.
    let file_lock = pool
        .file_stores()
        .iter()
        .any(|decl| decl.table.eq_ignore_ascii_case(&capture.table_name))
        .then(|| crate::addon::files::store::instance_lock(&capture.org_id, &capture.addon_id));
    let _file_guard = file_lock.as_ref().map(|lock| lock.lock());
    let sqlite_params: Vec<SqliteValue> = capture
        .params
        .iter()
        .map(json_to_sqlite_value)
        .collect::<Result<_, _>>()?;
    let mut conn = pool.writer().map_err(abi_to_storage)?;
    let _timeout = QueryTimeoutGuard::new(&conn, query_timeout_ms());
    let tx = conn.transaction().map_err(|e| map_sqlite_error(&e))?;
    let operation_id_hex = operation_id.to_hex();
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO __tentaflow_sync_applied (operation_id, applied_at_ms) \
             VALUES (?1, ?2)",
            rusqlite::params![operation_id_hex, sync_runtime::now_ms()],
        )
        .map_err(|e| map_sqlite_error(&e))?;
    require_host_row(
        &tx,
        "SELECT EXISTS(SELECT 1 FROM __tentaflow_sync_applied WHERE operation_id = ?1)",
        &operation_id_hex,
    )?;
    if inserted == 0 {
        tx.commit().map_err(|e| map_sqlite_error(&e))?;
        return Ok(0);
    }
    // Refused before anything runs; the dropped transaction also takes the
    // applied marker back.
    let rows = {
        // A peer's Core writes a collab store only by inserting an update
        // row, and a file store by inserting a file row or updating it (a
        // tombstone, a file committed again); nothing removes one except the
        // addon's own triggers.
        let collab = match capture.action {
            SqlWriteAction::Insert => CollabWrites::Allowed,
            SqlWriteAction::Update
                if pool
                    .file_stores()
                    .iter()
                    .any(|decl| decl.table.eq_ignore_ascii_case(&capture.table_name)) =>
            {
                CollabWrites::Allowed
            }
            _ => CollabWrites::Refused,
        };
        let mut write = match prepare_write(
            &tx,
            &pool,
            &capture.query,
            map_replicated_sqlite_error,
            collab,
        ) {
            Ok(write) if write.scope == StatementScope::Replicated => write,
            Ok(_) | Err(StorageSqlError::MixedLocalAndReplicated(_)) => {
                return Err(StorageSqlError::ReplicatedLocalTable(
                    capture.table_name.clone(),
                ));
            }
            Err(e) => return Err(e),
        };
        if !write.table.eq_ignore_ascii_case(&capture.table_name) {
            return Err(StorageSqlError::Internal(
                "replicated capture metadata mismatch".to_string(),
            ));
        }
        if accept_remote && matches!(capture.action, SqlWriteAction::Insert) {
            // The replaced row may be the parent of rows referencing it (a
            // note with its document updates): the key is gone only between
            // the DELETE and the INSERT, so the check waits for the commit.
            tx.execute_batch("PRAGMA defer_foreign_keys = ON")
                .map_err(|e| map_sqlite_error(&e))?;
            delete_existing_primary_key(&tx, capture)?;
        }
        write
            .statement
            .execute(rusqlite::params_from_iter(sqlite_params.iter()))
            .map_err(|e| map_replicated_sqlite_error(&e))?
    };
    // An UPDATE that matched no row means the INSERT creating the target has not
    // been replicated yet - a causal-ordering gap, deferred (not a conflict).
    // A DELETE matching no row is an idempotent no-op success: the row is already
    // absent, so the delete's intent ("ensure this row is gone") is satisfied and
    // there is nothing to wait for. Manual `accept_remote` resolution is exempt:
    // the operator explicitly chose to apply this payload, so a no-op UPDATE there
    // must surface as such rather than re-defer.
    if !accept_remote && rows == 0 && matches!(capture.action, SqlWriteAction::Update) {
        return Err(StorageSqlError::OrderingGap(format!(
            "update target row not present yet: {}/{}",
            capture.table_name, capture.resource_id
        )));
    }
    if rows > 0 && !pool.collab_tables().is_empty() {
        if let Some(doc_id) = crate::collab::hooks::updated_doc(capture) {
            mark_materialization_pending(&tx, &doc_id)?;
        }
    }
    tx.commit().map_err(|e| map_sqlite_error(&e))?;
    if rows > 0 {
        notify_file_access(&pool, std::slice::from_ref(capture));
    }
    Ok(rows as u64)
}

fn notify_file_access(pool: &AddonDbPool, writes: &[SqlWriteCapture]) {
    if writes.is_empty() || pool.file_access_changes.receiver_count() == 0 {
        return;
    }
    // Append-only collaboration data cannot withdraw a file grant. The
    // file table itself, parents and addon-defined ACLs can.
    let protected = pool.collab_tables();
    let files = pool.file_stores();
    if writes.iter().any(|capture| {
        !protected.contains(&capture.table_name.to_ascii_lowercase())
            || files
                .iter()
                .any(|f| f.table.eq_ignore_ascii_case(&capture.table_name))
    }) {
        pool.file_access_changes.send_replace(());
    }
}

/// Marks a document's materialization pending, in the transaction that
/// wrote its update rows: a crash before the addon stored the view leaves
/// the mark, and the next start materializes the document (a room's queue
/// and the materializer's schedule live in memory only). Every mark raises
/// `seq`, so clearing an older one never clears a newer.
fn mark_materialization_pending(
    tx: &rusqlite::Transaction<'_>,
    doc_id: &str,
) -> Result<(), StorageSqlError> {
    tx.execute(
        "INSERT INTO __tentaflow_collab_pending (doc_id, seq) VALUES (?1, 1)          ON CONFLICT(doc_id) DO UPDATE SET seq = seq + 1",
        [doc_id],
    )
    .map_err(|e| map_sqlite_error(&e))?;
    Ok(())
}

/// Removes the local row a replicated INSERT replaces under `accept_remote`.
/// Every primary-key column is bound to the value the INSERT gives it, so a
/// composite key deletes exactly that row; an INSERT that does not name the
/// whole key with bound parameters is refused rather than guessed at.
fn delete_existing_primary_key(
    tx: &rusqlite::Transaction<'_>,
    capture: &SqlWriteCapture,
) -> Result<(), StorageSqlError> {
    let primary_key = table_primary_key(tx, &capture.table_name)?.unwrap_or_default();
    if primary_key.is_empty() {
        return Err(StorageSqlError::Internal(format!(
            "table {} has no primary key for accept_remote",
            capture.table_name
        )));
    }
    let Some(params) = crate::addon::sql_shape::insert_key_params(&capture.query, &primary_key)
    else {
        return Err(StorageSqlError::Internal(format!(
            "accept_remote needs an INSERT into {} naming every primary-key column with a bound parameter",
            capture.table_name
        )));
    };
    let mut conditions = Vec::with_capacity(primary_key.len());
    let mut values = Vec::with_capacity(primary_key.len());
    for (index, (column, param)) in primary_key.iter().zip(params).enumerate() {
        conditions.push(format!("{} = ?{}", quote_identifier(column)?, index + 1));
        let value = param
            .checked_sub(1)
            .and_then(|i| capture.params.get(i))
            .ok_or_else(|| {
                StorageSqlError::Internal("accept_remote key parameter missing".to_string())
            })?;
        values.push(json_to_sqlite_value(value)?);
    }
    let sql = format!(
        "DELETE FROM {} WHERE {}",
        quote_identifier(&capture.table_name)?,
        conditions.join(" AND ")
    );
    tx.execute(&sql, rusqlite::params_from_iter(values.iter()))
        .map_err(|e| map_sqlite_error(&e))?;
    Ok(())
}

/// Primary-key columns of `table` in key order, lowercased; empty for a rowid
/// table without a declared key, `None` when the table does not exist or has
/// no key and declares a column named like the rowid: that name then means the
/// column, which identifies no row.
fn table_primary_key(
    conn: &rusqlite::Connection,
    table: &str,
) -> Result<Option<Vec<String>>, StorageSqlError> {
    let mut stmt = conn
        .prepare_cached("SELECT lower(name), pk FROM pragma_table_info(?1) ORDER BY pk")
        .map_err(|e| map_sqlite_error(&e))?;
    let columns: Vec<(String, i64)> = stmt
        .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))
        .and_then(|rows| rows.collect())
        .map_err(|e| map_sqlite_error(&e))?;
    if columns.iter().all(|(_, pk)| *pk == 0)
        && (columns.is_empty()
            || columns
                .iter()
                .any(|(name, _)| crate::addon::sql_shape::is_rowid(name)))
    {
        return Ok(None);
    }
    Ok(Some(
        columns
            .into_iter()
            .filter(|(_, pk)| *pk > 0)
            .map(|(name, _)| name)
            .collect(),
    ))
}

/// Fails unless a row `exists_sql` looks for by `key` is there after Core
/// inserted it into one of its own tables. An addon database migrated before
/// migrations were kept off those tables may hold a trigger on one, and a
/// trigger can drop the insert (`RAISE(IGNORE)`) without failing it, or delete
/// the row after it was counted as inserted.
fn require_host_row(
    conn: &rusqlite::Connection,
    exists_sql: &str,
    key: &str,
) -> Result<(), StorageSqlError> {
    let kept: bool = conn
        .query_row(exists_sql, [key], |row| row.get(0))
        .map_err(|e| map_sqlite_error(&e))?;
    if kept {
        return Ok(());
    }
    Err(StorageSqlError::StoreFailure(
        "the addon database dropped a row of Core's own tables".to_string(),
    ))
}

pub fn record_sync_conflict(
    capture: &SqlWriteCapture,
    operation_id: OperationId,
    source_node_id: &str,
    error: &StorageSqlError,
) -> Result<(), StorageSqlError> {
    let pool = open_addon_db(&capture.org_id, &capture.addon_id).map_err(abi_to_storage)?;
    let conn = pool.writer().map_err(abi_to_storage)?;
    let capture_json = serde_json::to_string(capture)
        .map_err(|e| StorageSqlError::Internal(format!("conflict capture: {e}")))?;
    conn.execute(
        "INSERT OR IGNORE INTO __tentaflow_sync_conflicts \
         (operation_id, org_id, addon_id, table_name, resource_type, resource_id, action, \
          source_node_id, error_kind, error_message, capture_json, created_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        rusqlite::params![
            operation_id.to_hex(),
            &capture.org_id,
            &capture.addon_id,
            &capture.table_name,
            &capture.resource_type,
            &capture.resource_id,
            capture.action.as_str(),
            source_node_id,
            error.kind(),
            error.to_string(),
            capture_json,
            sync_runtime::now_ms()
        ],
    )
    .map_err(|e| map_sqlite_error(&e))?;
    require_host_row(
        &conn,
        "SELECT EXISTS(SELECT 1 FROM __tentaflow_sync_conflicts WHERE operation_id = ?1)",
        &operation_id.to_hex(),
    )
}

pub fn list_sync_conflicts(
    org_id: &str,
    addon_id: &str,
    status: Option<&str>,
    limit: usize,
) -> Result<Vec<SyncConflictRow>, StorageSqlError> {
    open_addon_db(org_id, addon_id).map_err(abi_to_storage)?;
    let pool = acquire_pool(org_id, addon_id)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    let status_filter = status.unwrap_or("open");
    let mut stmt = conn
        .prepare(
            "SELECT operation_id, org_id, addon_id, table_name, resource_type, resource_id, \
                    action, source_node_id, error_kind, error_message, status, created_at_ms, \
                    resolved_at_ms, resolution \
             FROM __tentaflow_sync_conflicts \
             WHERE status = ?1 \
             ORDER BY created_at_ms ASC \
             LIMIT ?2",
        )
        .map_err(|e| map_sqlite_error(&e))?;
    let rows = stmt
        .query_map(rusqlite::params![status_filter, limit as i64], |row| {
            Ok(SyncConflictRow {
                operation_id: row.get(0)?,
                org_id: row.get(1)?,
                addon_id: row.get(2)?,
                table_name: row.get(3)?,
                resource_type: row.get(4)?,
                resource_id: row.get(5)?,
                action: row.get(6)?,
                source_node_id: row.get(7)?,
                error_kind: row.get(8)?,
                error_message: row.get(9)?,
                status: row.get(10)?,
                created_at_ms: row.get(11)?,
                resolved_at_ms: row.get(12)?,
                resolution: row.get(13)?,
            })
        })
        .map_err(|e| map_sqlite_error(&e))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| map_sqlite_error(&e))?;
    Ok(rows)
}

pub fn resolve_sync_conflict(
    org_id: &str,
    addon_id: &str,
    operation_id: OperationId,
    resolution: SyncConflictResolution,
) -> Result<SyncConflictResolveResult, StorageSqlError> {
    open_addon_db(org_id, addon_id).map_err(abi_to_storage)?;
    let pool = acquire_pool(org_id, addon_id)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    let operation_id_hex = operation_id.to_hex();
    let conflict = load_open_conflict(&conn, &operation_id_hex)?;
    let mut rows_affected = 0;
    let status = match resolution {
        SyncConflictResolution::KeepLocal | SyncConflictResolution::Ignore => "ignored",
        SyncConflictResolution::AcceptRemote => {
            rows_affected =
                apply_replicated_write_with_resolution(&conflict.capture, operation_id, true)?;
            "resolved"
        }
    };
    conn.execute(
        "UPDATE __tentaflow_sync_conflicts \
         SET status = ?2, resolved_at_ms = ?3, resolution = ?4 \
         WHERE operation_id = ?1 AND status = 'open'",
        rusqlite::params![
            operation_id_hex,
            status,
            sync_runtime::now_ms(),
            resolution.as_str()
        ],
    )
    .map_err(|e| map_sqlite_error(&e))?;
    Ok(SyncConflictResolveResult {
        operation_id: operation_id.to_hex(),
        status: status.to_string(),
        resolution: resolution.as_str().to_string(),
        rows_affected,
    })
}

struct OpenConflict {
    capture: SqlWriteCapture,
}

fn load_open_conflict(
    conn: &rusqlite::Connection,
    operation_id: &str,
) -> Result<OpenConflict, StorageSqlError> {
    conn.query_row(
        "SELECT capture_json FROM __tentaflow_sync_conflicts \
         WHERE operation_id = ?1 AND status = 'open'",
        rusqlite::params![operation_id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| map_sqlite_error(&e))?
    .map(|capture_json| {
        serde_json::from_str::<SqlWriteCapture>(&capture_json)
            .map(|capture| OpenConflict { capture })
    })
    .transpose()
    .map_err(|e| StorageSqlError::Internal(format!("conflict capture: {e}")))?
    .ok_or_else(|| StorageSqlError::Internal("open conflict not found".to_string()))
}

pub fn drain_installed_sql_captures(
    db: &DbPool,
    limit_per_addon: usize,
) -> Result<usize, StorageSqlError> {
    let mut drained = 0usize;
    for addon_id in installed_sql_addon_ids(db)? {
        drained += drain_pending_captures_for_addon("org-default", &addon_id, limit_per_addon)?;
    }
    Ok(drained)
}

/// Enabled addons that declare `[storage] sql = true`, with their database
/// opened (sync bootstrap tables present).
pub(crate) fn installed_sql_addon_ids(db: &DbPool) -> Result<Vec<String>, StorageSqlError> {
    let addons = repository::list_addons(db)
        .map_err(|e| StorageSqlError::Internal(format!("list addons: {e}")))?;
    let mut ids = Vec::new();
    for addon in addons {
        if !addon.is_enabled {
            continue;
        }
        let manifest = parse_manifest_toml(&addon.manifest_json)
            .map_err(|e| StorageSqlError::Internal(format!("parse addon manifest: {e}")))?;
        let uses_sql = manifest
            .storage
            .as_ref()
            .map(|storage| storage.sql)
            .unwrap_or(false);
        if !uses_sql {
            continue;
        }
        open_addon_db("org-default", &addon.addon_id).map_err(abi_to_storage)?;
        ids.push(addon.addon_id);
    }
    Ok(ids)
}

pub fn drain_pending_captures_for_addon(
    org_id: &str,
    addon_id: &str,
    limit: usize,
) -> Result<usize, StorageSqlError> {
    drain_pending_captures_with(
        org_id,
        addon_id,
        limit,
        &|capture, operation_id| match operation_id {
            Some(op_id) => sync_runtime::record_sql_capture_outbox_only(capture, op_id),
            None => sync_runtime::record_sql_capture(capture),
        },
    )
}

/// Records how a pending capture reaches the ledger: a fresh append, or only
/// the outbox fan-out when an earlier attempt already appended the operation.
pub(crate) type CaptureRecorder<'a> = dyn Fn(
        SqlWriteCapture,
        Option<OperationId>,
    ) -> crate::sync::ledger::LedgerResult<Option<sync_runtime::SqlCaptureRecordResult>>
    + 'a;

pub(crate) fn drain_pending_captures_with(
    org_id: &str,
    addon_id: &str,
    limit: usize,
    record: &CaptureRecorder<'_>,
) -> Result<usize, StorageSqlError> {
    let pool = acquire_pool(org_id, addon_id)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    let captures = load_pending_captures(&conn, limit)?;
    drop(conn);
    let mut drained = 0usize;
    for row in captures {
        let result = match row.operation_id.as_deref() {
            Some(operation_id) => OperationId::from_hex(operation_id)
                .and_then(|op_id| record(row.capture.clone(), Some(op_id))),
            None => record(row.capture.clone(), None),
        };
        match result {
            Ok(Some(record)) => {
                mark_capture_status(
                    &pool,
                    &row.capture.capture_id,
                    "ledgered",
                    None,
                    Some(record.op_id),
                );
                drained += 1;
            }
            Ok(None) => break,
            Err(e) => mark_capture_status(
                &pool,
                &row.capture.capture_id,
                "error",
                Some(&e.to_string()),
                None,
            ),
        }
    }
    Ok(drained)
}

struct PendingCaptureRow {
    capture: SqlWriteCapture,
    operation_id: Option<String>,
}

fn load_pending_captures(
    conn: &rusqlite::Connection,
    limit: usize,
) -> Result<Vec<PendingCaptureRow>, StorageSqlError> {
    let mut stmt = conn
        .prepare(
            "SELECT capture_id, org_id, addon_id, table_name, action, resource_type, resource_id, \
             query, params_json, rows_affected, last_insert_id, actor_user_id, created_at_ms, \
             operation_id \
             FROM __tentaflow_sync_captures \
             WHERE status IN ('pending','error') \
             ORDER BY created_at_ms ASC, rowid ASC \
             LIMIT ?1",
        )
        .map_err(|e| map_sqlite_error(&e))?;
    let rows = stmt
        .query_map(rusqlite::params![limit as i64], |row| {
            let action: String = row.get(4)?;
            let params_json: String = row.get(8)?;
            let params = serde_json::from_str::<Vec<JsonValue>>(&params_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let action = SqlWriteAction::from_str(&action).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(PendingCaptureRow {
                capture: SqlWriteCapture {
                    capture_id: row.get(0)?,
                    org_id: row.get(1)?,
                    addon_id: row.get(2)?,
                    table_name: row.get(3)?,
                    action,
                    resource_type: row.get(5)?,
                    resource_id: row.get(6)?,
                    query: row.get(7)?,
                    params,
                    rows_affected: row.get::<_, i64>(9)? as u64,
                    last_insert_id: row.get(10)?,
                    actor_user_id: row.get(11)?,
                    created_at_ms: row.get(12)?,
                },
                operation_id: row.get(13)?,
            })
        })
        .map_err(|e| map_sqlite_error(&e))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| map_sqlite_error(&e))?;
    Ok(rows)
}

// =============================================================================
// Retention of the sync bookkeeping tables (driven by `sync::runtime`)
// =============================================================================

/// Outcome of pruning ledgered capture rows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CapturePrune {
    /// Rows deleted.
    pub deleted: usize,
    /// Deleted rows whose operation the ledger no longer held (lost in a power
    /// cut between the append and the flush, or dropped by a ledger wipe). The
    /// row was already `ledgered`, so no path would ever have sent it again;
    /// appending it now would replay an old write over newer state on every
    /// peer, so it is only reported.
    pub missing_in_ledger: usize,
}

/// Deletes capture rows that reached the ledger. Nothing reads a row after it
/// was ledgered - the operation carries the same statement - so the row is a
/// second copy of every write. `op_held` answers whether the ledger still holds
/// the operation (full or compacted to its chain position); it only feeds the
/// `missing_in_ledger` report.
pub(crate) fn prune_ledgered_captures(
    org_id: &str,
    addon_id: &str,
    ledgered_before_ms: i64,
    limit: usize,
    op_held: &dyn Fn(OperationId) -> bool,
) -> Result<CapturePrune, StorageSqlError> {
    let pool = acquire_pool(org_id, addon_id)?;
    let mut conn = pool.get().map_err(abi_to_storage)?;
    let rows: Vec<(String, Option<String>)> = conn
        .prepare(
            "SELECT capture_id, operation_id FROM __tentaflow_sync_captures \
             WHERE status = 'ledgered' AND ledgered_at_ms < ?1 \
             ORDER BY ledgered_at_ms ASC LIMIT ?2",
        )
        .and_then(|mut stmt| {
            stmt.query_map(rusqlite::params![ledgered_before_ms, limit as i64], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect()
        })
        .map_err(|e| map_sqlite_error(&e))?;
    let mut outcome = CapturePrune::default();
    let tx = conn.transaction().map_err(|e| map_sqlite_error(&e))?;
    for (capture_id, operation_id) in rows {
        let held = operation_id
            .as_deref()
            .and_then(|hex| OperationId::from_hex(hex).ok())
            .is_some_and(op_held);
        if !held {
            outcome.missing_in_ledger += 1;
        }
        outcome.deleted += tx
            .execute(
                "DELETE FROM __tentaflow_sync_captures WHERE capture_id = ?1",
                [&capture_id],
            )
            .map_err(|e| map_sqlite_error(&e))?;
    }
    tx.commit().map_err(|e| map_sqlite_error(&e))?;
    if outcome.missing_in_ledger > 0 {
        warn!(
            addon_id,
            missing = outcome.missing_in_ledger,
            "storage_sql_exec: pruned ledgered captures whose operation the ledger no longer holds"
        );
    }
    Ok(outcome)
}

/// Deletes the applied markers of `operation_ids`. The marker makes a
/// replicated apply idempotent while its inbox entry may still be drained
/// again; the caller removes it only for entries already settled.
pub(crate) fn delete_applied_markers(
    org_id: &str,
    addon_id: &str,
    operation_ids: &[OperationId],
) -> Result<usize, StorageSqlError> {
    if operation_ids.is_empty() {
        return Ok(0);
    }
    let pool = acquire_pool(org_id, addon_id)?;
    let mut conn = pool.writer().map_err(abi_to_storage)?;
    let tx = conn.transaction().map_err(|e| map_sqlite_error(&e))?;
    let mut deleted = 0usize;
    for op_id in operation_ids {
        deleted += tx
            .execute(
                "DELETE FROM __tentaflow_sync_applied WHERE operation_id = ?1",
                [op_id.to_hex()],
            )
            .map_err(|e| map_sqlite_error(&e))?;
    }
    tx.commit().map_err(|e| map_sqlite_error(&e))?;
    Ok(deleted)
}

/// Whether an operator still has to decide about `operation_id`.
pub(crate) fn has_open_conflict(
    org_id: &str,
    addon_id: &str,
    operation_id: OperationId,
) -> Result<bool, StorageSqlError> {
    let pool = acquire_pool(org_id, addon_id)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM __tentaflow_sync_conflicts \
                       WHERE operation_id = ?1 AND status = 'open')",
        [operation_id.to_hex()],
        |row| row.get::<_, bool>(0),
    )
    .map_err(|e| map_sqlite_error(&e))
}

/// Primary-key columns of `table` in the addon database, lowercased; empty for
/// a rowid table without a declared key. `None` when no key is known here, see
/// `table_primary_key`.
pub(crate) fn primary_key_columns(
    org_id: &str,
    addon_id: &str,
    table: &str,
) -> Result<Option<Vec<String>>, StorageSqlError> {
    let pool = acquire_pool(org_id, addon_id)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    table_primary_key(&conn, table)
}

/// Deletes conflicts an operator closed (`resolved`, `ignored`, `superseded`)
/// before `resolved_before_ms`. Open conflicts are never touched.
pub(crate) fn prune_closed_conflicts(
    org_id: &str,
    addon_id: &str,
    resolved_before_ms: i64,
    limit: usize,
) -> Result<usize, StorageSqlError> {
    let pool = acquire_pool(org_id, addon_id)?;
    let conn = pool.get().map_err(abi_to_storage)?;
    conn.execute(
        "DELETE FROM __tentaflow_sync_conflicts WHERE operation_id IN ( \
             SELECT operation_id FROM __tentaflow_sync_conflicts \
             WHERE status IN ('resolved','ignored','superseded') \
               AND resolved_at_ms IS NOT NULL AND resolved_at_ms < ?1 \
             LIMIT ?2)",
        rusqlite::params![resolved_before_ms, limit as i64],
    )
    .map_err(|e| map_sqlite_error(&e))
}

fn build_capture(
    org_id: &str,
    addon_id: &str,
    table_name: &str,
    action: SqlWriteAction,
    query: &str,
    params: &[JsonValue],
    rows_affected: u64,
    last_insert_id: i64,
    actor_user_id: Option<String>,
) -> Result<SqlWriteCapture, StorageSqlError> {
    let created_at_ms = sync_runtime::now_ms();
    let params_json = serde_json::to_vec(params)
        .map_err(|e| StorageSqlError::Internal(format!("capture params: {e}")))?;
    let resource_id = match action {
        SqlWriteAction::Insert if last_insert_id > 0 => last_insert_id.to_string(),
        _ => query_hash_short(&format!(
            "{}:{}:{}:{}",
            table_name,
            action.as_str(),
            query,
            hex::encode(sha256(&params_json))
        )),
    };
    // The id only names the capture row and travels inside the operation; no
    // path re-derives it (a drain re-reads it from the row, and a replica
    // deduplicates by operation id and chain position). Deriving it from the
    // statement made two identical statements in one millisecond collide on
    // the primary key and fail the whole write.
    let capture_id = uuid::Uuid::now_v7().simple().to_string();
    Ok(SqlWriteCapture {
        capture_id,
        org_id: org_id.to_string(),
        addon_id: addon_id.to_string(),
        table_name: table_name.to_string(),
        action,
        resource_type: table_name.to_string(),
        resource_id,
        query: query.to_string(),
        params: params.to_vec(),
        rows_affected,
        last_insert_id,
        actor_user_id,
        created_at_ms,
    })
}

fn insert_capture(
    tx: &rusqlite::Transaction<'_>,
    capture: &SqlWriteCapture,
) -> Result<(), StorageSqlError> {
    sync_runtime::ensure_sql_capture_fits(capture).map_err(|e| match e {
        SyncLedgerError::OperationTooLarge { .. } => StorageSqlError::TooLargeToSync(e.to_string()),
        other => StorageSqlError::Internal(format!("capture size: {other}")),
    })?;
    let params_json = serde_json::to_string(&capture.params)
        .map_err(|e| StorageSqlError::Internal(format!("capture params: {e}")))?;
    tx.execute(
        "INSERT INTO __tentaflow_sync_captures \
         (capture_id, org_id, addon_id, table_name, action, resource_type, resource_id, query, \
          params_json, rows_affected, last_insert_id, actor_user_id, created_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        rusqlite::params![
            &capture.capture_id,
            &capture.org_id,
            &capture.addon_id,
            &capture.table_name,
            capture.action.as_str(),
            &capture.resource_type,
            &capture.resource_id,
            &capture.query,
            params_json,
            capture.rows_affected as i64,
            capture.last_insert_id,
            capture.actor_user_id,
            capture.created_at_ms
        ],
    )
    .map_err(|e| map_sqlite_error(&e))?;
    require_host_row(
        tx,
        "SELECT EXISTS(SELECT 1 FROM __tentaflow_sync_captures WHERE capture_id = ?1)",
        &capture.capture_id,
    )
}

fn publish_capture(pool: &AddonDbPool, capture: &SqlWriteCapture) {
    match sync_runtime::record_sql_capture(capture.clone()) {
        Ok(Some(record)) => mark_capture_status(
            pool,
            &capture.capture_id,
            "ledgered",
            None,
            Some(record.op_id),
        ),
        Ok(None) => {}
        Err(e) => mark_capture_status(
            pool,
            &capture.capture_id,
            "error",
            Some(&e.to_string()),
            None,
        ),
    }
}

fn mark_capture_status(
    pool: &AddonDbPool,
    capture_id: &str,
    status: &str,
    error_message: Option<&str>,
    operation_id: Option<OperationId>,
) {
    let Ok(conn) = pool.writer() else {
        warn!(%capture_id, "addon capture status update deferred");
        return;
    };
    let ledgered_at_ms = if status == "ledgered" {
        Some(sync_runtime::now_ms())
    } else {
        None
    };
    let operation_id = operation_id.map(|op_id| op_id.to_hex());
    if let Err(e) = conn.execute(
        "UPDATE __tentaflow_sync_captures \
         SET status = ?2, error_message = ?3, ledgered_at_ms = ?4, \
             operation_id = COALESCE(?5, operation_id) \
         WHERE capture_id = ?1",
        rusqlite::params![
            capture_id,
            status,
            error_message,
            ledgered_at_ms,
            operation_id
        ],
    ) {
        warn!(
            "storage_sql_exec: nie udalo sie oznaczyc capture {}: {}",
            capture_id, e
        );
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn abi_to_storage(e: AbiError) -> StorageSqlError {
    match e {
        AbiError::Timeout => StorageSqlError::Unavailable,
        _ => StorageSqlError::Internal(format!("pool: {:?}", e)),
    }
}

#[cfg(test)]
mod tests {

    /// Ending a query must not wait for the watchdog: a stepped sleep once
    /// added a flat ~50 ms to every addon SQL call.
    #[test]
    fn a_finished_query_releases_its_watchdog_at_once() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let started = Instant::now();
        for _ in 0..20 {
            let guard = QueryTimeoutGuard::new(&conn, query_timeout_ms());
            conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
                .unwrap();
            drop(guard);
        }
        let per_call = started.elapsed() / 20;
        assert!(
            per_call < Duration::from_millis(5),
            "each guarded query cost {per_call:?}"
        );
    }

    /// The watchdog still does its job: a query running past its deadline is
    /// interrupted.
    #[test]
    fn a_query_past_its_deadline_is_interrupted() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let other = rusqlite::Connection::open_in_memory().unwrap();
        let _later = QueryTimeoutGuard::new(&other, query_timeout_ms());
        let _guard = QueryTimeoutGuard::new(&conn, 100);
        let started = Instant::now();
        let result = conn.query_row(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) \
             SELECT count(*) FROM c",
            [],
            |r| r.get::<_, i64>(0),
        );
        assert!(result.is_err(), "an endless query must be interrupted");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    use super::*;

    fn with_tmp_home<F: FnOnce()>(f: F) {
        let _guard = crate::addon::fs_sandbox::test_home_lock()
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
    fn sql_authority_resolves_real_relations_and_rejects_stale_write_permissions() {
        with_tmp_home(|| {
            let org = "org-default";
            let addon = crate::addon::fs_sandbox::unique_test_addon_id("sql-policy");
            let pool = crate::addon::storage_sql::open_addon_db(org, &addon).unwrap();
            pool.get()
                .unwrap()
                .execute_batch(
                    "CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL);
                 CREATE TABLE members (id INTEGER PRIMARY KEY);",
                )
                .unwrap();
            let query = "WITH page AS (SELECT id FROM notes)
                         SELECT page.id FROM page JOIN members ON members.id = page.id
                         WHERE page.id IN (SELECT value FROM json_each(?1))";
            assert_eq!(
                proxy_tables(org, &addon, [query]).unwrap(),
                [("members".to_owned(), false), ("notes".to_owned(), false)]
                    .into_iter()
                    .collect(),
            );
            let dir = tempfile::tempdir().unwrap();
            let db = crate::db::init(&dir.path().join("core.db")).unwrap();
            let epoch = repository::get_sync_permission_epoch(&db, org).unwrap();
            let context = || {
                Some(SqlWriteContext {
                    user_id: Some("member".into()),
                    policy: Some((&db, epoch)),
                })
            };
            repository::bump_sync_permission_epoch_with_conn(&db.write().unwrap(), org).unwrap();
            let insert = "INSERT INTO notes(title) VALUES ('must roll back')";
            assert!(matches!(
                exec_for_addon(org, &addon, insert, &[], context()),
                Err(StorageSqlError::UnknownAuthority)
            ));
            assert!(matches!(
                transaction_for_addon(org, &addon, &[(insert.into(), vec![])], context()),
                Err(StorageSqlError::UnknownAuthority)
            ));
            let count: i64 = pool.get().unwrap().query_row(
                "SELECT (SELECT count(*) FROM notes) + (SELECT count(*) FROM __tentaflow_sync_captures)",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(count, 0);
        });
    }

    #[test]
    fn exec_for_addon_persists_sync_capture_with_write() {
        with_tmp_home(|| {
            let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("sync-capture-test");
            let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            {
                let conn = pool.get().expect("conn");
                conn.execute(
                    "CREATE TABLE contacts (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
                    [],
                )
                .expect("create table");
            }

            let (rows, last_id) = exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO contacts (name) VALUES (?1)",
                &[JsonValue::String("Jan".to_string())],
                Some(SqlWriteContext {
                    user_id: Some("7".to_string()),
                    policy: None,
                }),
            )
            .expect("exec");

            assert_eq!(rows, 1);
            assert_eq!(last_id, 1);

            let conn = pool.get().expect("conn");
            let row = conn
                .query_row(
                    "SELECT table_name, action, resource_type, resource_id, actor_user_id, status \
                     FROM __tentaflow_sync_captures",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                        ))
                    },
                )
                .expect("capture row");

            assert_eq!(row.0, "contacts");
            assert_eq!(row.1, "insert");
            assert_eq!(row.2, "contacts");
            assert_eq!(row.3, "1");
            assert_eq!(row.4, "7");
            assert_eq!(row.5, "pending");
        });
    }

    /// Regression (Notes draft expiry, `AbiError(5)` "database is locked"):
    /// the write transaction read the schema before writing, so a commit by
    /// another connection in between failed the write at once instead of
    /// waiting out busy_timeout. A writer committing in a tight loop hits
    /// that window within a few hundred writes.
    #[test]
    fn an_addon_write_waits_out_a_concurrent_commit() {
        use std::sync::atomic::{AtomicBool, Ordering};
        with_tmp_home(|| {
            let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("busy-snapshot-test");
            let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TABLE drafts (id INTEGER PRIMARY KEY, issued_at INTEGER NOT NULL);
                     CREATE TABLE other (x INTEGER NOT NULL);",
                )
                .expect("create tables");
            pool.set_local_tables(&["drafts".to_string()])
                .expect("local tables");

            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let writer = {
                let (pool, stop) = (pool.clone(), std::sync::Arc::clone(&stop));
                std::thread::spawn(move || {
                    let conn = pool.get().expect("writer conn");
                    let mut commits = 0i64;
                    while !stop.load(Ordering::Relaxed) {
                        conn.execute("INSERT INTO other (x) VALUES (?1)", [commits])
                            .expect("writer commit");
                        commits += 1;
                    }
                    commits
                })
            };
            let failures: Vec<String> = (0..500)
                .filter_map(|_| {
                    exec_for_addon(
                        "org-default",
                        &addon_id,
                        "DELETE FROM drafts WHERE issued_at < ?1",
                        &[JsonValue::from(0)],
                        None,
                    )
                    .err()
                    .map(|e| e.to_string())
                })
                .collect();
            stop.store(true, Ordering::Relaxed);
            assert!(writer.join().expect("writer") > 0);
            assert!(
                failures.is_empty(),
                "{} of 500 writes failed, first: {}",
                failures.len(),
                failures[0]
            );
        });
    }

    #[test]
    fn drain_without_runtime_keeps_pending_capture() {
        with_tmp_home(|| {
            let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("drain-test");
            let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            {
                let conn = pool.get().expect("conn");
                conn.execute(
                    "CREATE TABLE contacts (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
                    [],
                )
                .expect("create table");
            }

            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO contacts (name) VALUES (?1)",
                &[JsonValue::String("Anna".to_string())],
                Some(SqlWriteContext {
                    user_id: Some("9".to_string()),
                    policy: None,
                }),
            )
            .expect("exec");

            let drained =
                drain_pending_captures_for_addon("org-default", &addon_id, 100).expect("drain");
            assert_eq!(drained, 0);

            let conn = pool.get().expect("conn");
            let status: String = conn
                .query_row("SELECT status FROM __tentaflow_sync_captures", [], |row| {
                    row.get(0)
                })
                .expect("capture status");
            assert_eq!(status, "pending");
        });
    }

    #[test]
    fn apply_replicated_write_executes_without_capture_loop() {
        with_tmp_home(|| {
            let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("replicated-apply-test");
            let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            {
                let conn = pool.get().expect("conn");
                conn.execute(
                    "CREATE TABLE contacts (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
                    [],
                )
                .expect("create table");
            }

            let capture = SqlWriteCapture {
                capture_id: "remote-capture-1".to_string(),
                org_id: "org-default".to_string(),
                addon_id: addon_id.clone(),
                table_name: "contacts".to_string(),
                action: SqlWriteAction::Insert,
                resource_type: "contacts".to_string(),
                resource_id: "1".to_string(),
                query: "INSERT INTO contacts (id, name) VALUES (?1, ?2)".to_string(),
                params: vec![JsonValue::from(1), JsonValue::String("Ewa".to_string())],
                rows_affected: 1,
                last_insert_id: 1,
                actor_user_id: Some("11".to_string()),
                created_at_ms: sync_runtime::now_ms(),
            };

            let operation_id = OperationId::from_hash([3; 32]);
            let rows = apply_replicated_write(&capture, operation_id).expect("apply");
            assert_eq!(rows, 1);
            let rows = apply_replicated_write(&capture, operation_id).expect("apply again");
            assert_eq!(rows, 0);

            let conn = pool.get().expect("conn");
            let name: String = conn
                .query_row("SELECT name FROM contacts WHERE id = 1", [], |row| {
                    row.get(0)
                })
                .expect("contact");
            assert_eq!(name, "Ewa");
            let capture_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM __tentaflow_sync_captures",
                    [],
                    |row| row.get(0),
                )
                .expect("capture count");
            assert_eq!(capture_count, 0);
            let applied_count: i64 = conn
                .query_row("SELECT COUNT(*) FROM __tentaflow_sync_applied", [], |row| {
                    row.get(0)
                })
                .expect("applied count");
            assert_eq!(applied_count, 1);
        });
    }

    #[test]
    fn record_sync_conflict_persists_open_conflict() {
        with_tmp_home(|| {
            let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("conflict-record-test");
            let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            let capture = SqlWriteCapture {
                capture_id: "remote-capture-conflict".to_string(),
                org_id: "org-default".to_string(),
                addon_id: addon_id.clone(),
                table_name: "contacts".to_string(),
                action: SqlWriteAction::Insert,
                resource_type: "contacts".to_string(),
                resource_id: "1".to_string(),
                query: "INSERT INTO contacts (id, name) VALUES (?1, ?2)".to_string(),
                params: vec![JsonValue::from(1), JsonValue::String("Ewa".to_string())],
                rows_affected: 1,
                last_insert_id: 1,
                actor_user_id: Some("11".to_string()),
                created_at_ms: sync_runtime::now_ms(),
            };
            let operation_id = OperationId::from_hash([4; 32]);

            record_sync_conflict(
                &capture,
                operation_id,
                "node_b",
                &StorageSqlError::SqlConstraint,
            )
            .expect("record conflict");
            record_sync_conflict(
                &capture,
                operation_id,
                "node_b",
                &StorageSqlError::SqlConstraint,
            )
            .expect("record conflict again");

            let conn = pool.get().expect("conn");
            let row = conn
                .query_row(
                    "SELECT operation_id, source_node_id, error_kind, status, COUNT(*) OVER () \
                     FROM __tentaflow_sync_conflicts",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, i64>(4)?,
                        ))
                    },
                )
                .expect("conflict row");

            assert_eq!(row.0, operation_id.to_hex());
            assert_eq!(row.1, "node_b");
            assert_eq!(row.2, "sql_constraint");
            assert_eq!(row.3, "open");
            assert_eq!(row.4, 1);
        });
    }

    #[test]
    fn list_sync_conflicts_returns_open_rows() {
        with_tmp_home(|| {
            let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("conflict-list-test");
            crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            let capture = conflict_capture(&addon_id, "Ewa");
            let operation_id = OperationId::from_hash([5; 32]);
            record_sync_conflict(
                &capture,
                operation_id,
                "node_b",
                &StorageSqlError::SqlConstraint,
            )
            .expect("record conflict");

            let conflicts =
                list_sync_conflicts("org-default", &addon_id, Some("open"), 10).expect("list");

            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].operation_id, operation_id.to_hex());
        });
    }

    #[test]
    fn resolve_sync_conflict_keep_local_marks_ignored() {
        with_tmp_home(|| {
            let addon_id =
                crate::addon::fs_sandbox::unique_test_addon_id("conflict-keep-local-test");
            crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            let capture = conflict_capture(&addon_id, "Ewa");
            let operation_id = OperationId::from_hash([6; 32]);
            record_sync_conflict(
                &capture,
                operation_id,
                "node_b",
                &StorageSqlError::SqlConstraint,
            )
            .expect("record conflict");

            let result = resolve_sync_conflict(
                "org-default",
                &addon_id,
                operation_id,
                SyncConflictResolution::KeepLocal,
            )
            .expect("resolve");

            assert_eq!(result.status, "ignored");
            assert_eq!(result.resolution, "keep_local");
        });
    }

    #[test]
    fn resolve_sync_conflict_accept_remote_replaces_existing_insert() {
        with_tmp_home(|| {
            let addon_id =
                crate::addon::fs_sandbox::unique_test_addon_id("conflict-accept-remote-test");
            let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
                .expect("open addon db");
            {
                let conn = pool.get().expect("conn");
                conn.execute(
                    "CREATE TABLE contacts (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
                    [],
                )
                .expect("create table");
                conn.execute("INSERT INTO contacts (id, name) VALUES (1, 'Local')", [])
                    .expect("insert local");
            }
            let capture = conflict_capture(&addon_id, "Remote");
            let operation_id = OperationId::from_hash([7; 32]);
            record_sync_conflict(
                &capture,
                operation_id,
                "node_b",
                &StorageSqlError::SqlConstraint,
            )
            .expect("record conflict");

            let result = resolve_sync_conflict(
                "org-default",
                &addon_id,
                operation_id,
                SyncConflictResolution::AcceptRemote,
            )
            .expect("resolve");

            assert_eq!(result.status, "resolved");
            let conn = pool.get().expect("conn");
            let name: String = conn
                .query_row("SELECT name FROM contacts WHERE id = 1", [], |row| {
                    row.get(0)
                })
                .expect("name");
            assert_eq!(name, "Remote");
        });
    }

    /// Regression (round 8, item 4): a trigger an older migration left on one of
    /// Core's tables could drop a row without an error. A conflict was then
    /// closed unseen, a replicated write counted as applied before and a local
    /// write committed without ever replicating. Each is now a store failure.
    #[test]
    fn a_row_a_trigger_drops_from_core_tables_is_a_store_failure() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("dropped-core-row");
            let sql = |text: &str| pool.get().expect("conn").execute_batch(text).expect(text);
            sql("CREATE TABLE contacts (id INTEGER PRIMARY KEY, name TEXT NOT NULL)");
            let capture = conflict_capture(&addon_id, "Remote");
            let record = |n: u8| {
                record_sync_conflict(
                    &capture,
                    OperationId::from_hash([n; 32]),
                    "node_b",
                    &StorageSqlError::SqlConstraint,
                )
            };
            record(1).expect("recorded");
            for (when, body) in [
                ("BEFORE", "SELECT RAISE(IGNORE)"),
                ("AFTER", "DELETE FROM {table} WHERE rowid = NEW.rowid"),
            ] {
                for name in ["sync_conflicts", "sync_applied", "sync_captures"] {
                    let table = format!("__tentaflow_{name}");
                    let body = body.replace("{table}", &table);
                    sql(&format!(
                        "DROP TRIGGER IF EXISTS drop_{name};
                         CREATE TRIGGER drop_{name} {when} INSERT ON {table}
                         BEGIN {body}; END"
                    ));
                }
                record(1).expect("the same conflict again is recorded already");
                let refused = [
                    record(2).err(),
                    apply_replicated_write(&capture, OperationId::from_hash([3; 32])).err(),
                    exec_for_addon(
                        "org-default",
                        &addon_id,
                        "INSERT INTO contacts (id, name) VALUES (7, 'Local')",
                        &[],
                        None,
                    )
                    .err(),
                ];
                for error in refused {
                    assert!(
                        matches!(error, Some(StorageSqlError::StoreFailure(_))),
                        "{when}: {error:?}"
                    );
                }
            }
            let rows: i64 = pool
                .get()
                .expect("conn")
                .query_row("SELECT COUNT(*) FROM contacts", [], |row| row.get(0))
                .expect("rows");
            assert_eq!(rows, 0);
        });
    }

    /// Addon SQL at run time changes no schema, so it puts no trigger on Core's
    /// tables either, wherever the statement hides the `CREATE`.
    #[test]
    fn runtime_sql_creates_no_trigger() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("runtime-ddl");
            pool.get()
                .expect("conn")
                .execute_batch("CREATE TABLE items (id INTEGER)")
                .expect("schema");
            let trigger = "CREATE TRIGGER x BEFORE INSERT ON __tentaflow_sync_conflicts \
                           BEGIN SELECT RAISE(IGNORE); END";
            for prefix in [
                "",
                "/* a */ -- b\n",
                "; ",
                "EXPLAIN SELECT 1; ",
                "SELECT 1; ",
                "WITH a AS (SELECT 1) SELECT * FROM a; ",
                "INSERT INTO items (id) VALUES (1); ",
            ] {
                let query = format!("{prefix}{trigger}");
                let _ = exec_for_addon("org-default", &addon_id, &query, &[], None);
                let _ = query_for_addon("org-default", &addon_id, &query, &[], None);
                let _ = transaction_for_addon(
                    "org-default",
                    &addon_id,
                    &[(query.clone(), Vec::new())],
                    None,
                );
                let created: i64 = pool
                    .get()
                    .expect("conn")
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE name = 'x'",
                        [],
                        |row| row.get(0),
                    )
                    .expect("schema");
                assert_eq!(created, 0, "{query}");
            }
        });
    }

    /// Core's bookkeeping tables are refused however the statement names them:
    /// the table comes from the compiled statement, not from its first word.
    #[test]
    fn writes_to_internal_tables_are_blocked_on_every_path() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("internal-guard");
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TABLE audit (id INTEGER PRIMARY KEY AUTOINCREMENT, op TEXT);
                     CREATE TRIGGER audit_forges_marker AFTER INSERT ON audit BEGIN
                       INSERT INTO __tentaflow_sync_applied (operation_id, applied_at_ms)
                       VALUES (new.op, 0);
                     END;",
                )
                .expect("schema");
            for query in [
                "UPDATE __tentaflow_sync_captures SET status = 'ledgered'",
                "UPDATE OR IGNORE __tentaflow_sync_applied SET applied_at_ms = 0",
                "DELETE FROM main.__tentaflow_local_tables",
                "DELETE FROM \"__tentaflow_sync_conflicts\"",
                "INSERT INTO main.[__tentaflow_sync_applied] (operation_id, applied_at_ms) VALUES ('x', 0)",
                "DELETE FROM sqlite_sequence",
                "INSERT INTO audit (op) VALUES ('forged')",
            ] {
                let err = exec_for_addon("org-default", &addon_id, query, &[], None)
                    .expect_err(query);
                assert!(
                    matches!(err, StorageSqlError::InternalTableBlocked),
                    "{query}: {err:?}"
                );
                assert!(matches!(err.as_abi(), AbiError::Permission));
                let err = transaction_for_addon(
                    "org-default",
                    &addon_id,
                    &[(query.to_string(), Vec::new())],
                    None,
                )
                .expect_err(query);
                assert!(matches!(err, StorageSqlError::InternalTableBlocked));
                let mut remote = n3_remote(&addon_id, SqlWriteAction::Update, query, Vec::new());
                remote.action = parse_write_action_and_table(query).expect("verb").0;
                let err = apply_replicated_write(&remote, OperationId::from_hash([9; 32]))
                    .expect_err(query);
                assert!(matches!(err, StorageSqlError::InternalTableBlocked));
            }
            let conn = pool.get().expect("conn");
            let (local, applied, captures): (i64, i64, i64) = conn
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM __tentaflow_local_tables), \
                            (SELECT COUNT(*) FROM __tentaflow_sync_applied), \
                            (SELECT COUNT(*) FROM __tentaflow_sync_captures)",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .expect("counts");
            assert_eq!((local, applied, captures), (0, 0, 0));
        });
    }

    /// Rule J21: update rows of a `[[collab_store]]` are written by Core
    /// only. Addon SQL cannot insert, rewrite or delete them on any path; a
    /// replicated INSERT (Core's own row from a peer), Core's collab path and
    /// the addon's own triggers still can.
    #[test]
    fn collab_tables_are_written_by_core_only() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("collab-j21");
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TABLE docs (id TEXT PRIMARY KEY);
                     CREATE TABLE doc_updates (id TEXT PRIMARY KEY, doc_id TEXT NOT NULL \
                       REFERENCES docs(id), kind INTEGER, data BLOB, author_user_id TEXT, \
                       node_id TEXT, created_at INTEGER);
                     CREATE TABLE doc_purge (id TEXT PRIMARY KEY);
                     CREATE TRIGGER doc_purge_rows AFTER INSERT ON doc_purge BEGIN
                       DELETE FROM doc_updates WHERE doc_id = new.id;
                     END;",
                )
                .expect("schema");
            pool.set_collab_tables(&["doc_updates".to_string()])
                .expect("collab tables");
            let row = |id: &str| {
                vec![
                    JsonValue::from(id),
                    JsonValue::from("d1"),
                    JsonValue::from(1),
                    JsonValue::from("u1"),
                ]
            };
            let insert = "INSERT INTO doc_updates (id, doc_id, kind, author_user_id) \
                          VALUES (?1, ?2, ?3, ?4)";
            for (query, params) in [
                (insert, row("forged")),
                ("UPDATE doc_updates SET data = x'00'", Vec::new()),
                ("DELETE FROM main.\"doc_updates\"", Vec::new()),
            ] {
                let err = exec_for_addon("org-default", &addon_id, query, &params, None)
                    .expect_err(query);
                assert!(
                    matches!(err, StorageSqlError::CollabTableBlocked),
                    "{query}: {err:?}"
                );
                assert!(matches!(err.as_abi(), AbiError::Permission));
                let err = transaction_for_addon(
                    "org-default",
                    &addon_id,
                    &[(query.to_string(), params.clone())],
                    None,
                )
                .expect_err(query);
                assert!(matches!(err, StorageSqlError::CollabTableBlocked));
                if !query.starts_with("INSERT") {
                    let mut remote = n3_remote(&addon_id, SqlWriteAction::Update, query, params);
                    remote.action = parse_write_action_and_table(query).expect("verb").0;
                    let err = apply_replicated_write(&remote, OperationId::from_hash([7; 32]))
                        .expect_err(query);
                    assert!(matches!(err, StorageSqlError::CollabTableBlocked));
                }
            }
            // A create_row must insert into the parent table, nothing else.
            let err = transaction_for_collab(
                "org-default",
                &addon_id,
                Some((
                    "INSERT INTO doc_purge (id) VALUES (?1)",
                    &[JsonValue::from("d1")],
                    "docs",
                )),
                &[],
                None,
                None,
            )
            .expect_err("create_row into another table");
            assert!(matches!(err, StorageSqlError::InvalidParams(_)), "{err:?}");

            transaction_for_collab(
                "org-default",
                &addon_id,
                Some((
                    "INSERT INTO docs (id) VALUES (?1)",
                    &[JsonValue::from("d1")],
                    "docs",
                )),
                &[CollabStatement {
                    query: insert.to_string(),
                    params: row("core"),
                    actor: None,
                    skip_check: None,
                }],
                None,
                Some("u1".to_string()),
            )
            .expect("core path");
            let remote = n3_remote(&addon_id, SqlWriteAction::Insert, insert, row("peer"));
            apply_replicated_write(&remote, OperationId::from_hash([8; 32]))
                .expect("replicated insert");
            let count = |pool: &AddonDbPool| -> i64 {
                pool.get()
                    .expect("conn")
                    .query_row("SELECT COUNT(*) FROM doc_updates", [], |r| r.get(0))
                    .expect("count")
            };
            assert_eq!(count(&pool), 2);
            // The addon's purge trigger deletes the rows of its own document.
            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO doc_purge (id) VALUES ('d1')",
                &[],
                None,
            )
            .expect("trigger write");
            assert_eq!(count(&pool), 0);
        });
    }

    /// The metadata table of a `[[file_store]]` takes no write of the addon
    /// on any path; a peer's replicated INSERT and UPDATE (tombstone) apply,
    /// its DELETE does not.
    #[test]
    fn addon_cannot_write_file_store_table() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("file-j21");
            pool.get()
                .expect("conn")
                .execute_batch("CREATE TABLE files (id TEXT PRIMARY KEY, deleted_at INTEGER);")
                .expect("schema");
            pool.set_file_stores(&[crate::addon::files::FileStoreDecl {
                name: "files".into(),
                table: "files".into(),
                scope_column: "scope".into(),
                mode: crate::addon::files::StoreMode::Auto,
                replicate_max_bytes: 1 << 20,
                max_file_bytes: 1 << 20,
                mime_allow: Vec::new(),
            }])
            .expect("file stores");
            let insert = "INSERT INTO files (id) VALUES (?1)";
            let tombstone = "UPDATE files SET deleted_at = 1 WHERE id = ?1";
            for (query, params) in [
                (insert, vec![JsonValue::from("forged")]),
                (tombstone, vec![JsonValue::from("f1")]),
                ("DELETE FROM files", Vec::new()),
            ] {
                let err = exec_for_addon("org-default", &addon_id, query, &params, None)
                    .expect_err(query);
                assert!(matches!(err, StorageSqlError::FileTableBlocked), "{err:?}");
                let err = transaction_for_addon(
                    "org-default",
                    &addon_id,
                    &[(query.to_string(), params.clone())],
                    None,
                )
                .expect_err(query);
                assert!(matches!(err, StorageSqlError::FileTableBlocked), "{err:?}");
            }
            let remote = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                insert,
                vec![JsonValue::from("f1")],
            );
            apply_replicated_write(&remote, OperationId::from_hash([9; 32])).expect("peer insert");
            let remote = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                tombstone,
                vec![JsonValue::from("f1")],
            );
            apply_replicated_write(&remote, OperationId::from_hash([10; 32]))
                .expect("peer tombstone");
            let remote = n3_remote(
                &addon_id,
                SqlWriteAction::Delete,
                "DELETE FROM files",
                Vec::new(),
            );
            let err = apply_replicated_write(&remote, OperationId::from_hash([11; 32]))
                .expect_err("peer delete");
            assert!(matches!(err, StorageSqlError::FileTableBlocked), "{err:?}");
            let tombstoned: i64 = pool
                .get()
                .expect("conn")
                .query_row("SELECT COUNT(*) FROM files WHERE deleted_at = 1", [], |r| {
                    r.get(0)
                })
                .expect("count");
            assert_eq!(tombstoned, 1);
        });
    }

    /// The capture names the table the statement writes, whatever its text
    /// puts first.
    #[test]
    fn capture_records_the_table_the_statement_writes() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("capture-table");
            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO notes (id, title) VALUES (?1, 'a')",
                &[JsonValue::from("n1")],
                None,
            )
            .expect("insert");
            exec_for_addon(
                "org-default",
                &addon_id,
                "UPDATE OR IGNORE main.\"NOTES\" SET title = 'b' WHERE id = ?1",
                &[JsonValue::from("n1")],
                None,
            )
            .expect("update");
            let tables: Vec<String> = pool
                .get()
                .expect("conn")
                .prepare("SELECT table_name FROM __tentaflow_sync_captures ORDER BY rowid")
                .expect("prepare")
                .query_map([], |r| r.get(0))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            assert_eq!(tables, ["notes", "notes"]);

            // A foreign-key action is reported beside the target; the capture
            // still names the table the DELETE was aimed at.
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TABLE folders (id TEXT PRIMARY KEY);
                     CREATE TABLE folder_items (id TEXT PRIMARY KEY,
                       folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE);
                     INSERT INTO folders VALUES ('f1');
                     INSERT INTO folder_items VALUES ('i1', 'f1');",
                )
                .expect("schema");
            exec_for_addon(
                "org-default",
                &addon_id,
                "DELETE FROM folders WHERE id = ?1",
                &[JsonValue::from("f1")],
                None,
            )
            .expect("cascading delete");
            let (last, items): (String, i64) = pool
                .get()
                .expect("conn")
                .query_row(
                    "SELECT (SELECT table_name FROM __tentaflow_sync_captures \
                             ORDER BY rowid DESC LIMIT 1), \
                            (SELECT COUNT(*) FROM folder_items)",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .expect("capture");
            assert_eq!((last.as_str(), items), ("folders", 0));
        });
    }

    /// A CTE reports its name as the accessor of the reads it makes; those
    /// reads are the statement's own, so reading a local table through one
    /// into a replicated write is refused like a direct read.
    #[test]
    fn reads_through_a_cte_are_the_statements_own() {
        with_tmp_home(|| {
            let (addon_id, _pool) = local_addon("local-cte");
            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO notes (id) VALUES ('n1')",
                &[],
                None,
            )
            .expect("insert");
            let err = exec_for_addon(
                "org-default",
                &addon_id,
                "UPDATE notes SET feed_seq = \
                 (WITH c AS (SELECT seq FROM note_feed_clock) SELECT seq FROM c) WHERE id = 'n1'",
                &[],
                None,
            )
            .expect_err("local read through a CTE");
            assert!(
                matches!(err, StorageSqlError::MixedLocalAndReplicated(_)),
                "{err:?}"
            );
        });
    }

    /// `accept_remote` replaces exactly the row the INSERT names: on a
    /// composite key the other rows sharing one key column stay.
    #[test]
    fn accept_remote_binds_every_primary_key_column() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("accept-remote-composite");
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TABLE note_shares (note_id TEXT NOT NULL, user_id TEXT NOT NULL,
                                               role TEXT NOT NULL, PRIMARY KEY (note_id, user_id));
                     INSERT INTO note_shares VALUES ('n1', 'u1', 'viewer'), ('n1', 'u2', 'viewer'),
                                                    ('n2', 'u1', 'viewer');",
                )
                .expect("schema");
            let mut capture = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT INTO note_shares (role, user_id, note_id) VALUES (?1, ?2, ?3)",
                vec![
                    JsonValue::from("editor"),
                    JsonValue::from("u1"),
                    JsonValue::from("n1"),
                ],
            );
            capture.capture_id = "accept-remote-composite".to_string();
            let op_id = OperationId::from_hash([11; 32]);
            record_sync_conflict(&capture, op_id, "node_b", &StorageSqlError::SqlConstraint)
                .expect("conflict");
            resolve_sync_conflict(
                "org-default",
                &addon_id,
                op_id,
                SyncConflictResolution::AcceptRemote,
            )
            .expect("resolve");
            let rows: Vec<(String, String, String)> = pool
                .get()
                .expect("conn")
                .prepare("SELECT note_id, user_id, role FROM note_shares ORDER BY note_id, user_id")
                .expect("prepare")
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            let row = |n: &str, u: &str, r: &str| (n.to_string(), u.to_string(), r.to_string());
            assert_eq!(
                rows,
                [
                    row("n1", "u1", "editor"),
                    row("n1", "u2", "viewer"),
                    row("n2", "u1", "viewer")
                ]
            );

            // An INSERT that leaves part of the key to a default is refused.
            let mut partial = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT INTO note_shares (note_id, role) VALUES (?1, ?2)",
                vec![JsonValue::from("n1"), JsonValue::from("owner")],
            );
            partial.capture_id = "accept-remote-partial".to_string();
            let op_id = OperationId::from_hash([12; 32]);
            record_sync_conflict(&partial, op_id, "node_b", &StorageSqlError::SqlConstraint)
                .expect("conflict");
            let err = resolve_sync_conflict(
                "org-default",
                &addon_id,
                op_id,
                SyncConflictResolution::AcceptRemote,
            )
            .expect_err("partial key refused");
            assert!(matches!(err, StorageSqlError::Internal(_)));
            let count: i64 = pool
                .get()
                .expect("conn")
                .query_row("SELECT COUNT(*) FROM note_shares", [], |r| r.get(0))
                .expect("count");
            assert_eq!(count, 3);
        });
    }

    fn conflict_capture(addon_id: &str, name: &str) -> SqlWriteCapture {
        SqlWriteCapture {
            capture_id: format!("remote-capture-conflict-{addon_id}-{name}"),
            org_id: "org-default".to_string(),
            addon_id: addon_id.to_string(),
            table_name: "contacts".to_string(),
            action: SqlWriteAction::Insert,
            resource_type: "contacts".to_string(),
            resource_id: "1".to_string(),
            query: "INSERT INTO contacts (id, name) VALUES (?1, ?2)".to_string(),
            params: vec![JsonValue::from(1), JsonValue::String(name.to_string())],
            rows_affected: 1,
            last_insert_id: 1,
            actor_user_id: Some("11".to_string()),
            created_at_ms: sync_runtime::now_ms(),
        }
    }

    // -------------------------------------------------------------------------
    // N3 P0 probes (docs/robocze/notatki-n3/plan-n3.md, "P0 - wynik"): FTS5 and
    // triggers on a replicated table through every write path, statements that
    // match 0 rows on the source and on a replica, and a replicated statement
    // naming a column the replica's schema does not have yet.
    // -------------------------------------------------------------------------

    /// Notes-like schema as migration `006` plans it: `feed_seq` and the
    /// node-local clock written only by triggers, FTS kept by triggers.
    const N3_SCHEMA: &str = "
        CREATE TABLE notes (
          id TEXT PRIMARY KEY,
          owner_user_id TEXT NOT NULL DEFAULT 'u1',
          title TEXT NOT NULL DEFAULT '',
          content TEXT NOT NULL DEFAULT '',
          content_ms INTEGER NOT NULL DEFAULT 0,
          deleted_at INTEGER,
          feed_seq INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE note_feed_clock (id INTEGER PRIMARY KEY CHECK (id = 1), seq INTEGER NOT NULL);
        INSERT INTO note_feed_clock (id, seq) VALUES (1, 0);
        CREATE VIRTUAL TABLE note_fts USING fts5(
          note_id UNINDEXED, title, body, tokenize = 'unicode61 remove_diacritics 2');
        CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
          UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
          UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
            WHERE id = new.id;
          INSERT INTO note_fts (note_id, title, body)
            SELECT new.id, new.title, new.content WHERE new.deleted_at IS NULL;
        END;
        CREATE TRIGGER notes_au AFTER UPDATE OF title, content, deleted_at ON notes BEGIN
          UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
          UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
            WHERE id = new.id;
          DELETE FROM note_fts WHERE note_id = old.id;
          INSERT INTO note_fts (note_id, title, body)
            SELECT new.id, new.title, new.content WHERE new.deleted_at IS NULL;
        END;
        CREATE TRIGGER notes_ad AFTER DELETE ON notes BEGIN
          UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
          DELETE FROM note_fts WHERE note_id = old.id;
        END;";

    fn n3_addon(prefix: &str) -> (String, AddonDbPool) {
        let addon_id = crate::addon::fs_sandbox::unique_test_addon_id(prefix);
        let pool = crate::addon::storage_sql::open_addon_db("org-default", &addon_id)
            .expect("open addon db");
        // Same entry point as an addon migration (`migrations.rs`): a batch on a
        // pooled connection, outside capture.
        pool.get()
            .expect("conn")
            .execute_batch(N3_SCHEMA)
            .expect("n3 schema");
        (addon_id, pool)
    }

    fn n3_remote(
        addon_id: &str,
        action: SqlWriteAction,
        query: &str,
        params: Vec<JsonValue>,
    ) -> SqlWriteCapture {
        let (_, table) = parse_write_action_and_table(query).expect("table");
        SqlWriteCapture {
            capture_id: format!("remote-{}", query_hash_short(&format!("{query}{params:?}"))),
            org_id: "org-default".to_string(),
            addon_id: addon_id.to_string(),
            table_name: table.clone(),
            action,
            resource_type: table,
            resource_id: "remote".to_string(),
            query: query.to_string(),
            params,
            rows_affected: 1,
            last_insert_id: 0,
            actor_user_id: Some("u1".to_string()),
            created_at_ms: sync_runtime::now_ms(),
        }
    }

    fn n3_state(pool: &AddonDbPool, id: &str) -> (i64, i64, i64) {
        let conn = pool.get().expect("conn");
        let clock: i64 = conn
            .query_row("SELECT seq FROM note_feed_clock WHERE id = 1", [], |r| {
                r.get(0)
            })
            .expect("clock");
        let feed_seq: i64 = conn
            .query_row("SELECT feed_seq FROM notes WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .expect("feed_seq");
        let fts_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM note_fts WHERE note_id = ?1",
                [id],
                |r| r.get(0),
            )
            .expect("fts rows");
        (clock, feed_seq, fts_rows)
    }

    fn n3_captures(pool: &AddonDbPool) -> Vec<(String, String, i64, String)> {
        let conn = pool.get().expect("conn");
        let mut stmt = conn
            .prepare(
                "SELECT table_name, action, rows_affected, query FROM __tentaflow_sync_captures \
                 ORDER BY rowid",
            )
            .expect("prepare");
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("captures")
            .collect::<Result<_, _>>()
            .expect("captures")
    }

    fn n3_fts_hits(addon_id: &str, query: &str) -> Vec<Vec<SqlValue>> {
        query_for_addon(
            "org-default",
            addon_id,
            "SELECT note_id, bm25(note_fts, 0.0, 10.0, 1.0) AS rank, \
                    snippet(note_fts, 2, '[', ']', '...', 6) \
             FROM note_fts WHERE note_fts MATCH ?1 ORDER BY rank",
            &[JsonValue::String(query.to_string())],
            Some(50),
        )
        .expect("fts query through query_for_addon")
        .rows
    }

    /// Q1 + Q3: FTS5 works through the real addon storage path, and triggers on
    /// a replicated table (same-row column, node-local table, FTS) fire on
    /// `exec_for_addon`, `transaction_for_addon`, `apply_replicated_write` and
    /// `accept_remote`, while only the host statement is captured.
    #[test]
    fn n3_triggers_fire_on_every_write_path_and_only_host_statements_are_captured() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("n3-triggers");

            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO notes (id, title, content) VALUES (?1, ?2, ?3)",
                &[json!("n1"), json!("Łódź"), json!("Umowa najmu w Łodzi")],
                Some(SqlWriteContext {
                    user_id: Some("u1".to_string()),
                    policy: None,
                }),
            )
            .expect("exec insert");
            assert_eq!(n3_state(&pool, "n1"), (1, 1, 1));
            exec_for_addon(
                "org-default",
                &addon_id,
                "UPDATE notes SET content = ?2 WHERE id = ?1",
                &[json!("n1"), json!("Umowy dwie")],
                Some(SqlWriteContext {
                    user_id: Some("u1".to_string()),
                    policy: None,
                }),
            )
            .expect("exec update");
            assert_eq!(n3_state(&pool, "n1"), (2, 2, 1));

            transaction_for_addon(
                "org-default",
                &addon_id,
                &[
                    (
                        "INSERT INTO notes (id, title) VALUES (?1, ?2)".to_string(),
                        vec![json!("n2"), json!("Żółw")],
                    ),
                    (
                        "UPDATE notes SET title = ?2 WHERE id = ?1".to_string(),
                        vec![json!("n2"), json!("Żółw domowy")],
                    ),
                ],
                Some(SqlWriteContext {
                    user_id: Some("u1".to_string()),
                    policy: None,
                }),
            )
            .expect("transaction");
            assert_eq!(n3_state(&pool, "n2"), (4, 4, 1));

            let insert = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT INTO notes (id, title, content) VALUES (?1, ?2, ?3)",
                vec![json!("n3"), json!("Zdalna"), json!("Budżet kwartału")],
            );
            assert_eq!(
                apply_replicated_write(&insert, OperationId::from_hash([31; 32])).expect("apply"),
                1
            );
            assert_eq!(n3_state(&pool, "n3"), (5, 5, 1));
            let update = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE notes SET content = ?2 WHERE id = ?1",
                vec![json!("n3"), json!("Budżet roczny")],
            );
            apply_replicated_write(&update, OperationId::from_hash([32; 32])).expect("apply");
            assert_eq!(n3_state(&pool, "n3"), (6, 6, 1));

            // accept_remote of an INSERT deletes the local row first: the DELETE
            // trigger fires (clock +1), then the INSERT trigger (clock +1).
            let remote_n1 = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT INTO notes (id, title, content) VALUES (?1, ?2, ?3)",
                vec![json!("n1"), json!("Łódź"), json!("Wersja zdalna")],
            );
            let op = OperationId::from_hash([33; 32]);
            record_sync_conflict(&remote_n1, op, "node_b", &StorageSqlError::SqlConstraint)
                .expect("record conflict");
            resolve_sync_conflict(
                "org-default",
                &addon_id,
                op,
                SyncConflictResolution::AcceptRemote,
            )
            .expect("accept remote");
            assert_eq!(n3_state(&pool, "n1"), (8, 8, 1));

            // Only the four host statements of this node are captured, all on
            // `notes`; trigger writes (clock, feed_seq, FTS) never are.
            let captures = n3_captures(&pool);
            assert_eq!(captures.len(), 4, "{captures:?}");
            assert!(captures.iter().all(|c| c.0 == "notes"));
            assert!(captures.iter().all(|c| !c.3.contains("feed_seq")));

            // FTS5 is reachable through `query_for_addon` (read-only check passes).
            let hits = n3_fts_hits(&addon_id, "\"budzet\"*");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0][0].as_str(), Some("n3"));
            assert_eq!(hits[0][2].as_str(), Some("[Budżet] roczny"));
            // n3 by its title, n1 by the content accept_remote wrote; the old
            // n1 content left the index with its row.
            assert_eq!(n3_fts_hits(&addon_id, "\"zdalna\"*").len(), 2);
            assert!(n3_fts_hits(&addon_id, "\"umowy\"*").is_empty());
            // `ł` is not folded by unicode61 (see notes tests/fts_probe.rs).
            assert!(n3_fts_hits(&addon_id, "\"lodz\"*").is_empty());
            assert_eq!(n3_fts_hits(&addon_id, "\"łodz\"*").len(), 1);
        });
    }

    /// Q4 source side: a statement matching 0 rows is still captured (and so
    /// ledgered and replicated), with `rows_affected = 0`.
    #[test]
    fn n3_zero_row_statements_are_captured_on_the_source() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("n3-zero-src");
            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO notes (id, title) VALUES (?1, ?2)",
                &[json!("n1"), json!("A")],
                None,
            )
            .expect("insert");
            let statements: [(&str, Vec<JsonValue>); 4] = [
                (
                    "UPDATE notes SET title = ?2 WHERE id = ?1",
                    vec![json!("missing"), json!("B")],
                ),
                (
                    "UPDATE notes SET title = ?2 WHERE id = ?1 AND owner_user_id = ?3",
                    vec![json!("n1"), json!("B"), json!("someone-else")],
                ),
                ("DELETE FROM notes WHERE id = ?1", vec![json!("missing")]),
                (
                    "INSERT OR IGNORE INTO notes (id, title) VALUES (?1, ?2)",
                    vec![json!("n1"), json!("C")],
                ),
            ];
            for (q, p) in &statements {
                let (rows, _) = exec_for_addon("org-default", &addon_id, q, p, None).expect("exec");
                assert_eq!(rows, 0, "{q}");
            }
            let captures = n3_captures(&pool);
            assert_eq!(captures.len(), 5);
            assert!(captures[1..].iter().all(|c| c.2 == 0), "{captures:?}");
            // The ignored INSERT still advanced nothing, yet is captured as an insert.
            assert_eq!(captures[4].1, "insert");
        });
    }

    /// Q4 side finding, fixed in P2: two identical statements within the same
    /// millisecond (one transaction, or two calls on a fast path) used to get
    /// the same `capture_id` and fail the whole call on its primary key. Every
    /// capture now has its own id, and the drain keeps statement order.
    #[test]
    fn n3_identical_statements_in_one_millisecond_get_distinct_capture_ids() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("n3-capture-id");
            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO notes (id) VALUES (?1)",
                &[json!("n1")],
                None,
            )
            .expect("insert");
            let same = (
                "UPDATE notes SET title = ?2 WHERE id = ?1".to_string(),
                vec![json!("n1"), json!("Ten sam tytul")],
            );
            for _ in 0..20 {
                transaction_for_addon(
                    "org-default",
                    &addon_id,
                    &[same.clone(), same.clone()],
                    None,
                )
                .expect("identical statements in one transaction");
            }
            let captures = n3_captures(&pool);
            assert_eq!(captures.len(), 1 + 2 * 20);
            let conn = pool.get().expect("conn");
            let distinct: i64 = conn
                .query_row(
                    "SELECT COUNT(DISTINCT capture_id) FROM __tentaflow_sync_captures",
                    [],
                    |r| r.get(0),
                )
                .expect("distinct ids");
            assert_eq!(distinct, 41);
            // Captures of one millisecond come back in statement order.
            let pending = load_pending_captures(&conn, 100).expect("pending");
            let order: Vec<String> = pending
                .iter()
                .map(|row| row.capture.capture_id.clone())
                .collect();
            let by_rowid: Vec<String> = conn
                .prepare("SELECT capture_id FROM __tentaflow_sync_captures ORDER BY rowid")
                .expect("prepare")
                .query_map([], |r| r.get(0))
                .expect("rows")
                .collect::<Result<_, _>>()
                .expect("rows");
            assert_eq!(order, by_rowid);
        });
    }

    /// Q4 replica side: an UPDATE matching 0 rows (missing row OR a row the
    /// WHERE filters out, e.g. ACL) is an ordering gap and is not marked applied;
    /// INSERT OR IGNORE that inserts nothing and DELETE of a missing row are
    /// applied no-ops. LWW in SET (rule R3) always matches, so an older write
    /// lands as a no-op instead of a gap.
    #[test]
    fn n3_replica_zero_row_update_is_a_gap_other_zero_row_writes_are_noops() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("n3-zero-replica");
            pool.get()
                .expect("conn")
                .execute("INSERT INTO notes (id, title) VALUES ('n1', 'A')", [])
                .expect("seed");
            let applied = |op: [u8; 32]| -> i64 {
                pool.get()
                    .expect("conn")
                    .query_row(
                        "SELECT COUNT(*) FROM __tentaflow_sync_applied WHERE operation_id = ?1",
                        [OperationId::from_hash(op).to_hex()],
                        |r| r.get(0),
                    )
                    .expect("applied")
            };

            let missing = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE notes SET title = ?2 WHERE id = ?1",
                vec![json!("missing"), json!("B")],
            );
            assert!(matches!(
                apply_replicated_write(&missing, OperationId::from_hash([41; 32])),
                Err(StorageSqlError::OrderingGap(_))
            ));
            assert_eq!(applied([41; 32]), 0, "a gap stays retryable");

            let acl_filtered = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE notes SET title = ?2 WHERE id = ?1 AND owner_user_id = ?3",
                vec![json!("n1"), json!("B"), json!("someone-else")],
            );
            assert!(matches!(
                apply_replicated_write(&acl_filtered, OperationId::from_hash([42; 32])),
                Err(StorageSqlError::OrderingGap(_))
            ));

            let ignored = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT OR IGNORE INTO notes (id, title) VALUES (?1, ?2)",
                vec![json!("n1"), json!("C")],
            );
            assert_eq!(
                apply_replicated_write(&ignored, OperationId::from_hash([43; 32]))
                    .expect("ignored"),
                0
            );
            assert_eq!(applied([43; 32]), 1);
            let delete = n3_remote(
                &addon_id,
                SqlWriteAction::Delete,
                "DELETE FROM notes WHERE id = ?1",
                vec![json!("missing")],
            );
            assert_eq!(
                apply_replicated_write(&delete, OperationId::from_hash([44; 32])).expect("delete"),
                0
            );
            assert_eq!(applied([44; 32]), 1);

            let lww =
                "UPDATE notes SET content = CASE WHEN content_ms < ?2 THEN ?3 ELSE content END, \
                       content_ms = MAX(content_ms, ?2) WHERE id = ?1";
            let newer = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                lww,
                vec![json!("n1"), json!(2_000), json!("nowsza")],
            );
            let older = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                lww,
                vec![json!("n1"), json!(1_000), json!("starsza")],
            );
            assert_eq!(
                apply_replicated_write(&newer, OperationId::from_hash([45; 32])).expect("newer"),
                1
            );
            assert_eq!(
                apply_replicated_write(&older, OperationId::from_hash([46; 32])).expect("older"),
                1
            );
            let content: String = pool
                .get()
                .expect("conn")
                .query_row("SELECT content FROM notes WHERE id = 'n1'", [], |r| {
                    r.get(0)
                })
                .expect("content");
            assert_eq!(content, "nowsza");
            // Even a no-op LWW UPDATE fires `AFTER UPDATE OF content` triggers.
            assert_eq!(n3_state(&pool, "n1").0, 3);
        });
    }

    /// A full or failing disk passes: read as a failed write, it would end a
    /// replicated write as a conflict and drop a collab batch after its retries.
    /// An addon told so by the time limit's code would wait and repeat the
    /// call, and the answer must not depend on which node holds the data.
    #[test]
    fn a_failing_disk_is_an_outage_and_no_timeout() {
        use crate::addon::host_functions::sql::proxy_error_to_abi;
        use crate::services::storage_proxy::StorageProxyError;
        use rusqlite::ffi;
        for (code, abi) in [
            (ffi::SQLITE_FULL, AbiError::Operation),
            (ffi::SQLITE_IOERR_WRITE, AbiError::Operation),
            (ffi::SQLITE_CANTOPEN, AbiError::Operation),
            (ffi::SQLITE_BUSY, AbiError::Timeout),
        ] {
            let error =
                map_sqlite_error(&rusqlite::Error::SqliteFailure(ffi::Error::new(code), None));
            assert!(error.is_store_outage(), "{error}");
            assert_eq!(error.as_abi(), abi, "{error}");
            let remote = StorageProxyError::Remote {
                code: error.kind().to_string(),
                message: String::new(),
            };
            assert_eq!(proxy_error_to_abi(&remote), abi, "{error}");
        }
    }

    /// Q5 (H19), changed in P2: a replicated statement naming a column or
    /// table the replica's schema does not have yet waits for the schema
    /// (`schema_pending`) instead of failing as `sql_syntax`; nothing is marked
    /// applied, so it applies once the migration ran.
    #[test]
    fn n3_replica_missing_column_or_table_waits_for_the_schema() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("n3-missing-col");
            pool.get()
                .expect("conn")
                .execute("INSERT INTO notes (id) VALUES ('n1')", [])
                .expect("seed");
            let new_column = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE notes SET props_json = ?2 WHERE id = ?1",
                vec![json!("n1"), json!("{}")],
            );
            let err = apply_replicated_write(&new_column, OperationId::from_hash([51; 32]))
                .expect_err("missing column");
            assert_eq!(err.kind(), "schema_pending", "{err:?}");
            let new_table = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT INTO folders (id, name) VALUES (?1, ?2)",
                vec![json!("f1"), json!("Projekty")],
            );
            let err = apply_replicated_write(&new_table, OperationId::from_hash([52; 32]))
                .expect_err("missing table");
            assert_eq!(err.kind(), "schema_pending", "{err:?}");
            // The message alone decides nothing: a trigger of the addon may say
            // the same words about the data.
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TRIGGER refuse BEFORE UPDATE OF title ON notes
                     BEGIN SELECT RAISE(ABORT, 'no such table in this notebook'); END;",
                )
                .expect("trigger");
            let refused = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE notes SET title = ?2 WHERE id = ?1",
                vec![json!("n1"), json!("T")],
            );
            let err = apply_replicated_write(&refused, OperationId::from_hash([53; 32]))
                .expect_err("refused by the trigger");
            assert_eq!(err.kind(), "sql_constraint", "{err:?}");
            let applied: i64 = pool
                .get()
                .expect("conn")
                .query_row("SELECT COUNT(*) FROM __tentaflow_sync_applied", [], |r| {
                    r.get(0)
                })
                .expect("applied");
            assert_eq!(applied, 0);

            // The migration arrives: both writes apply.
            pool.get()
                .expect("conn")
                .execute_batch(
                    "ALTER TABLE notes ADD COLUMN props_json TEXT;
                     CREATE TABLE folders (id TEXT PRIMARY KEY, name TEXT NOT NULL);",
                )
                .expect("migration");
            assert_eq!(
                apply_replicated_write(&new_column, OperationId::from_hash([51; 32]))
                    .expect("column"),
                1
            );
            assert_eq!(
                apply_replicated_write(&new_table, OperationId::from_hash([52; 32]))
                    .expect("table"),
                1
            );
        });
    }

    fn local_addon(prefix: &str) -> (String, AddonDbPool) {
        let (addon_id, pool) = n3_addon(prefix);
        pool.set_local_tables(&["note_fts".to_string(), "Note_Feed_Clock".to_string()])
            .expect("local tables");
        pool.get()
            .expect("conn")
            .execute_batch(
                "CREATE TABLE note_tags (note_id TEXT NOT NULL, tag TEXT NOT NULL,
                                         PRIMARY KEY (note_id, tag));
                 CREATE TABLE tag_index (tag TEXT PRIMARY KEY, n INTEGER NOT NULL);
                 CREATE TRIGGER tag_index_writes_replicated AFTER INSERT ON tag_index BEGIN
                   INSERT OR IGNORE INTO note_tags (note_id, tag) VALUES ('x', new.tag);
                 END;",
            )
            .expect("extra schema");
        (addon_id, pool)
    }

    #[test]
    fn local_table_declaration_survives_reopening_the_database() {
        with_tmp_home(|| {
            let (addon_id, pool) = local_addon("local-persist");
            assert!(pool.local_tables().contains("note_feed_clock"));
            drop(pool);
            crate::addon::storage_sql::close_addon_db("org-default", &addon_id);
            let reopened =
                crate::addon::storage_sql::open_addon_db("org-default", &addon_id).expect("reopen");
            let mut names: Vec<String> = reopened.local_tables().iter().cloned().collect();
            names.sort();
            assert_eq!(names, vec!["note_feed_clock", "note_fts"]);
        });
    }

    #[test]
    fn exec_skips_capture_for_local_tables_and_refuses_mixed_statements() {
        with_tmp_home(|| {
            let (addon_id, pool) = local_addon("local-exec");
            // Replicated write: captured, and its triggers may maintain local tables.
            exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO notes (id, title) VALUES (?1, ?2)",
                &[json!("n1"), json!("Alfa")],
                None,
            )
            .expect("replicated insert");
            assert_eq!(n3_state(&pool, "n1"), (1, 1, 1));
            // Local-only writes, directly or through a subquery of local tables.
            exec_for_addon(
                "org-default",
                &addon_id,
                "UPDATE note_feed_clock SET seq = seq + 10 WHERE id = 1",
                &[],
                None,
            )
            .expect("local update");
            exec_for_addon(
                "org-default",
                &addon_id,
                "DELETE FROM note_fts WHERE note_id IN (SELECT note_id FROM note_fts WHERE title = ?1)",
                &[json!("Alfa")],
                None,
            )
            .expect("local delete");
            let captured: Vec<String> = n3_captures(&pool).into_iter().map(|c| c.0).collect();
            assert_eq!(captured, vec!["notes"]);

            // Mixed: replicated write reading a local table, local write reading a
            // replicated table, and a local write whose trigger writes replicated.
            for (query, params) in [
                (
                    "UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1) WHERE id = ?1",
                    vec![json!("n1")],
                ),
                (
                    "INSERT INTO note_fts (note_id, title, body) SELECT id, title, content FROM notes WHERE id = ?1",
                    vec![json!("n1")],
                ),
            ] {
                let err = exec_for_addon("org-default", &addon_id, query, &params, None)
                    .expect_err("mixed statement");
                assert_eq!(err.kind(), "mixed_local_replicated", "{query}");
            }
            pool.set_local_tables(&[
                "note_fts".into(),
                "note_feed_clock".into(),
                "tag_index".into(),
            ])
            .expect("local tables");
            let err = exec_for_addon(
                "org-default",
                &addon_id,
                "INSERT INTO tag_index (tag, n) VALUES (?1, 1)",
                &[json!("t")],
                None,
            )
            .expect_err("local write firing a replicated trigger write");
            assert_eq!(err.kind(), "mixed_local_replicated");
            assert_eq!(
                n3_captures(&pool).len(),
                1,
                "a refused statement captures nothing"
            );
        });
    }

    #[test]
    fn transaction_captures_only_its_replicated_statements() {
        with_tmp_home(|| {
            let (addon_id, pool) = local_addon("local-tx");
            transaction_for_addon(
                "org-default",
                &addon_id,
                &[
                    (
                        "INSERT INTO notes (id, title) VALUES (?1, ?2)".to_string(),
                        vec![json!("n1"), json!("Alfa")],
                    ),
                    (
                        "UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1".to_string(),
                        vec![],
                    ),
                    (
                        "INSERT INTO note_tags (note_id, tag) VALUES (?1, ?2)".to_string(),
                        vec![json!("n1"), json!("praca")],
                    ),
                    (
                        "INSERT INTO notes (id, title) VALUES (?1, ?2)".to_string(),
                        vec![json!("n3"), json!("Gamma")],
                    ),
                ],
                None,
            )
            .expect("transaction");
            let captured: Vec<String> = n3_captures(&pool).into_iter().map(|c| c.0).collect();
            assert_eq!(captured, vec!["notes", "note_tags", "notes"]);
            let title: String = pool
                .get()
                .unwrap()
                .query_row("SELECT title FROM notes WHERE id = 'n3'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(title, "Gamma");

            // One mixed statement rolls the whole transaction back.
            let err = transaction_for_addon(
                "org-default",
                &addon_id,
                &[
                    (
                        "INSERT INTO notes (id) VALUES (?1)".to_string(),
                        vec![json!("n2")],
                    ),
                    (
                        "INSERT INTO note_fts (note_id, title, body) SELECT id, title, '' FROM notes WHERE id = ?1".to_string(),
                        vec![json!("n2")],
                    ),
                ],
                None,
            )
            .expect_err("mixed statement");
            assert_eq!(err.kind(), "mixed_local_replicated");
            let n2: i64 = pool
                .get()
                .expect("conn")
                .query_row("SELECT COUNT(*) FROM notes WHERE id = 'n2'", [], |r| {
                    r.get(0)
                })
                .expect("count");
            assert_eq!(n2, 0);
            assert_eq!(n3_captures(&pool).len(), 3);
        });
    }

    #[test]
    fn replicated_writes_to_local_tables_are_refused_on_every_apply_path() {
        with_tmp_home(|| {
            let (addon_id, pool) = local_addon("local-apply");
            let local_write = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE note_feed_clock SET seq = ?1 WHERE id = 1",
                vec![json!(99)],
            );
            let mixed = n3_remote(
                &addon_id,
                SqlWriteAction::Update,
                "UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1) WHERE id = ?1",
                vec![json!("n1")],
            );
            for (index, capture) in [&local_write, &mixed].into_iter().enumerate() {
                let op_id = OperationId::from_hash([60 + index as u8; 32]);
                for accept_remote in [false, true] {
                    let err = apply_replicated_write_with_resolution(capture, op_id, accept_remote)
                        .expect_err("refused");
                    assert_eq!(err.kind(), "local_table_refused", "{}", capture.query);
                }
            }
            let conn = pool.get().expect("conn");
            let seq: i64 = conn
                .query_row("SELECT seq FROM note_feed_clock WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .expect("clock");
            assert_eq!(seq, 0);
            let applied: i64 = conn
                .query_row("SELECT COUNT(*) FROM __tentaflow_sync_applied", [], |r| {
                    r.get(0)
                })
                .expect("applied");
            assert_eq!(applied, 0, "a refused write leaves no applied marker");
            drop(conn);

            // A replicated write whose triggers maintain local tables applies.
            let insert = n3_remote(
                &addon_id,
                SqlWriteAction::Insert,
                "INSERT INTO notes (id, title) VALUES (?1, ?2)",
                vec![json!("n9"), json!("Beta")],
            );
            assert_eq!(
                apply_replicated_write(&insert, OperationId::from_hash([70; 32])).expect("apply"),
                1
            );
            assert_eq!(n3_state(&pool, "n9").2, 1);
        });
    }

    #[test]
    fn retention_helpers_prune_only_what_is_safe() {
        with_tmp_home(|| {
            let (addon_id, pool) = n3_addon("retention-helpers");
            let conn = pool.get().expect("conn");
            conn.execute_batch(
                "INSERT INTO __tentaflow_sync_captures
                   (capture_id, org_id, addon_id, table_name, action, resource_type, resource_id,
                    query, params_json, rows_affected, last_insert_id, status, created_at_ms,
                    ledgered_at_ms, operation_id)
                 VALUES
                   ('old', 'o', 'a', 'notes', 'update', 'notes', 'r', 'q', '[]', 1, 0, 'ledgered', 1, 100,
                    '0101010101010101010101010101010101010101010101010101010101010101'),
                   ('lost', 'o', 'a', 'notes', 'update', 'notes', 'r', 'q', '[]', 1, 0, 'ledgered', 1, 100,
                    '0202020202020202020202020202020202020202020202020202020202020202'),
                   ('fresh', 'o', 'a', 'notes', 'update', 'notes', 'r', 'q', '[]', 1, 0, 'ledgered', 1, 5000, NULL),
                   ('waiting', 'o', 'a', 'notes', 'update', 'notes', 'r', 'q', '[]', 1, 0, 'pending', 1, NULL, NULL);
                 INSERT INTO __tentaflow_sync_conflicts
                   (operation_id, org_id, addon_id, table_name, resource_type, resource_id, action,
                    source_node_id, error_kind, error_message, capture_json, status, created_at_ms,
                    resolved_at_ms)
                 VALUES
                   ('c1', 'o', 'a', 'notes', 'notes', 'r', 'update', 'n', 'k', 'm', '{}', 'resolved', 1, 100),
                   ('c2', 'o', 'a', 'notes', 'notes', 'r', 'update', 'n', 'k', 'm', '{}', 'open', 1, NULL),
                   ('c3', 'o', 'a', 'notes', 'notes', 'r', 'update', 'n', 'k', 'm', '{}', 'ignored', 1, 9000);",
            )
            .expect("seed");
            drop(conn);
            let held = |op: OperationId| op == OperationId::from_hash([1; 32]);
            let pruned = prune_ledgered_captures("org-default", &addon_id, 1000, 10, &held)
                .expect("prune captures");
            assert_eq!(
                pruned,
                CapturePrune {
                    deleted: 2,
                    missing_in_ledger: 1
                }
            );
            let left: Vec<String> = pool
                .get()
                .expect("conn")
                .prepare("SELECT capture_id FROM __tentaflow_sync_captures ORDER BY capture_id")
                .expect("prepare")
                .query_map([], |r| r.get(0))
                .expect("rows")
                .collect::<Result<_, _>>()
                .expect("rows");
            assert_eq!(left, vec!["fresh", "waiting"]);
            assert_eq!(
                prune_closed_conflicts("org-default", &addon_id, 1000, 10).expect("conflicts"),
                1
            );
        });
    }
}
