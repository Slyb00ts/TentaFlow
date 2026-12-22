// =============================================================================
// File: collab/store.rs - the collab store of an addon database. Reads a
//       document as merged state (`__tentaflow_collab_state`, node-local)
//       plus the update rows past it, writes batches of updates through the
//       captured path (`transaction_for_collab`, replicated, actor = author)
//       and keeps the registry of client ids Core issued per document
//       (`__tentaflow_collab_clients`), the rebuild generation of its
//       room (`__tentaflow_collab_epochs`), whether a process is using
//       the store (`__tentaflow_collab_running`) and how many processes
//       stopped while using it (`__tentaflow_collab_crashes`). Core's own tables are written on a
//       plain pool connection: they are neither captured nor addon-writable.
// Example: let loaded = store::load(&key, &decl)?;
// =============================================================================

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde_json::{json, Value as JsonValue};
use tentaflow_sdk_spec::{CollabApplyInput, CollabApplyOutput, TraceId};
use yrs::updates::decoder::Decode;
use yrs::{Doc, ReadTxn, Transact, Update};

use super::{CollabError, CollabStoreDecl, RoomKey};
use crate::addon::storage_sql::{get_addon_pool, AddonDbPool};
use crate::addon::storage_sql_exec::{
    transaction_for_collab, CollabStatement, CollabTarget, StorageSqlError,
};

/// Columns of an update table besides the document column
/// (`[[collab_store]] doc_column`).
pub const UPDATE_COLUMNS: &[&str] = &[
    "id",
    "kind",
    "data",
    "author_user_id",
    "node_id",
    "created_at",
];

/// `kind` of an update row (plan A.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    /// First update of a document written before collaborative editing,
    /// built from its stored text ([`backfill_initial`]).
    Initial = 0,
    /// Typed in an editor.
    Edit = 1,
    /// Written without a client: a tool, a flow block, a job, an import.
    Write = 2,
}

/// A stored update row: its id and its bytes.
pub type StoredRow = (String, Vec<u8>);

/// One row about to be written.
#[derive(Debug, Clone)]
pub struct NewRow {
    pub kind: UpdateKind,
    pub data: Vec<u8>,
}

/// The addon's parent-row statement, in the JSON parameter form the capture
/// stores.
#[derive(Debug, Clone)]
pub struct CreateRow {
    pub query: String,
    pub params: Vec<JsonValue>,
}

/// A document read from the store.
pub struct LoadedDoc {
    pub doc: Doc,
    /// Every update row up to this rowid is in `doc`.
    pub upto_rowid: i64,
    /// Rows were applied past the stored state, so the state is worth saving.
    pub state_stale: bool,
    /// The newest update row (by `created_at`, then id), read in the same
    /// transaction as `doc`; `None` for a document without rows.
    pub newest: Option<NewestRow>,
    /// The stored rebuild generation of the room (0 when never raised).
    pub epoch: u64,
    /// This read wrote the document's first update from its legacy text
    /// (marked pending with it): the view is materialized once it is in.
    pub initial_written: bool,
}

/// The newest update row of a document: its node does the document's
/// once-only work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewestRow {
    pub node_id: String,
    pub kind: i64,
    pub created_at: i64,
    pub update_count: u64,
}

impl NewestRow {
    /// Whether this node wrote it. Every node reads the same rows once they
    /// replicated, so at most one answers true; the initial row (node '')
    /// belongs to none. A node without the sync runtime replicates nothing
    /// and is the only one.
    pub fn authored_here(&self) -> bool {
        match crate::sync::runtime::local_node_id().filter(|n| !n.is_empty()) {
            Some(local) => self.node_id == local,
            None => true,
        }
    }

    /// An edit or a write, not the update backfilled from older text.
    pub fn edited(&self) -> bool {
        self.kind != UpdateKind::Initial as i64
    }
}

pub(super) fn pool(key: &RoomKey) -> Result<AddonDbPool, CollabError> {
    get_addon_pool(&key.org_id, &key.addon_id).ok_or(CollabError::NotDeclared)
}

pub(super) fn ident(name: &str) -> String {
    // Declared names are plain identifiers (checked at manifest parse).
    format!("\"{name}\"")
}

pub(super) fn db_error(e: rusqlite::Error) -> CollabError {
    CollabError::Store(e.to_string())
}

/// The row id of an update of `doc_id`: hex [`fields_digest`] of a label,
/// the document and the bytes, so the same bytes written twice to one
/// document (a retried batch, a peer's copy) are one row, while two
/// documents holding identical bytes (an imported deletion of their first
/// character) get a row each.
///
/// [`fields_digest`]: tentaflow_richdoc::fields_digest
pub fn row_id(doc_id: &str, data: &[u8]) -> String {
    hex::encode(tentaflow_richdoc::fields_digest(&[
        b"tentaflow.collab.update.v1",
        doc_id.as_bytes(),
        data,
    ]))
}

/// Run when an update `INSERT OR IGNORE` changed nothing: the id must name
/// the same bytes of the same document, or the write is refused instead of
/// being confirmed while the bytes are not stored.
fn skip_check(
    decl: &CollabStoreDecl,
    id: &str,
    doc_id: &str,
    data: &[u8],
) -> (String, Vec<JsonValue>) {
    (
        format!(
            "SELECT EXISTS (SELECT 1 FROM {} WHERE id = ?1 AND {} = ?2 AND data = ?3)",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ),
        vec![json!(id), json!(doc_id), bytes_param(data)],
    )
}

pub(crate) fn bytes_param(data: &[u8]) -> JsonValue {
    json!({ "$bytes": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, data) })
}

/// Reads a document: merged state, then every update row past it, and its
/// newest row, all in one read transaction, after writing the first update
/// of a legacy document that has none yet.
pub fn load(key: &RoomKey, decl: &CollabStoreDecl) -> Result<LoadedDoc, CollabError> {
    #[cfg(test)]
    if injected_failures::take(&key.addon_id, injected_failures::Op::Load) {
        return Err(CollabError::Store("database is locked".into()));
    }
    let initial_written = ensure_initial(key, decl)?;
    let pool = pool(key)?;
    let pooled = pool.get().map_err(|_| CollabError::Busy)?;
    let conn = pooled.unchecked_transaction().map_err(db_error)?;
    let state: Option<(Vec<u8>, i64)> = match conn.query_row(
        "SELECT state, upto_rowid FROM __tentaflow_collab_state WHERE doc_id = ?1",
        [&key.doc_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ) {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(db_error(e)),
    };
    let doc = tentaflow_richdoc::new_ydoc(None);
    let mut upto = 0;
    if let Some((state, state_upto)) = state {
        // A purge deletes a document's rows but not Core's cache of them.
        let has_rows: bool = conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM {} WHERE {} = ?1)",
                    ident(&decl.updates_table),
                    ident(&decl.doc_column)
                ),
                [&key.doc_id],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if has_rows {
            match Update::decode_v1(&state) {
                Ok(update) => {
                    doc.transact_mut()
                        .apply_update(update)
                        .map_err(|_| CollabError::Corrupt)?;
                    upto = state_upto;
                }
                Err(_) => tracing::warn!(
                    addon = %key.addon_id,
                    "collab store: stored state unreadable, rebuilding from rows"
                ),
            }
        }
    }
    let (rows, last) = read_rows(&conn, key, decl, upto, &HashSet::new())?;
    let newest = conn
        .query_row(
            &format!(
                "SELECT node_id, kind, created_at, (SELECT count(*) FROM {0} WHERE {1} = ?1) FROM {0} WHERE {1} = ?1 \
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                ident(&decl.updates_table),
                ident(&decl.doc_column)
            ),
            [&key.doc_id],
            |row| {
                Ok(NewestRow {
                    node_id: row.get(0)?,
                    kind: row.get(1)?,
                    created_at: row.get(2)?,
                    update_count: row.get::<_, i64>(3)? as u64,
                })
            },
        )
        .optional()
        .map_err(db_error)?;
    let epoch: i64 = conn
        .query_row(
            "SELECT epoch FROM __tentaflow_collab_epochs WHERE doc_id = ?1",
            [&key.doc_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error)?
        .unwrap_or(0);
    let applied = apply_rows(&doc, key, &rows);
    Ok(LoadedDoc {
        doc,
        upto_rowid: last.max(upto),
        state_stale: applied > 0,
        newest,
        epoch: epoch as u64,
        initial_written,
    })
}

/// Update rows (id, data) of a document past `after`, except the ids in
/// `skip` (rows a room wrote itself), and the last rowid read.
pub fn read_after(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    after: i64,
    skip: &HashSet<String>,
) -> Result<(Vec<StoredRow>, i64), CollabError> {
    let pool = pool(key)?;
    let pooled = pool.get().map_err(|_| CollabError::Busy)?;
    // Ids and bytes in one read transaction: between two separate reads a
    // purge could free a rowid that another document's row then takes.
    let conn = pooled.unchecked_transaction().map_err(db_error)?;
    read_rows(&conn, key, decl, after, skip)
}

fn read_rows(
    conn: &rusqlite::Connection,
    key: &RoomKey,
    decl: &CollabStoreDecl,
    after: i64,
    skip: &HashSet<String>,
) -> Result<(Vec<StoredRow>, i64), CollabError> {
    // Ids first: a room re-reading after its own batch fetches no bytes.
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT rowid, id FROM {} WHERE {} = ?1 AND rowid > ?2 ORDER BY rowid",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ))
        .map_err(db_error)?;
    let mut last = after;
    let mut wanted: Vec<(i64, String)> = Vec::new();
    let mut rows = stmt
        .query(rusqlite::params![key.doc_id, after])
        .map_err(db_error)?;
    while let Some(row) = rows.next().map_err(db_error)? {
        let rowid: i64 = row.get(0).map_err(db_error)?;
        let id: String = row.get(1).map_err(db_error)?;
        last = rowid;
        if !skip.contains(&id) {
            wanted.push((rowid, id));
        }
    }
    // The row is named by its rowid, its id and its document, so bytes of
    // another document can never come back even if the caller reads
    // outside a transaction.
    let mut data_stmt = conn
        .prepare_cached(&format!(
            "SELECT data FROM {} WHERE rowid = ?1 AND id = ?2 AND {} = ?3",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ))
        .map_err(db_error)?;
    let mut out = Vec::with_capacity(wanted.len());
    for (rowid, id) in wanted {
        match data_stmt.query_row(rusqlite::params![rowid, id, key.doc_id], |row| {
            row.get::<_, Vec<u8>>(0)
        }) {
            Ok(data) => out.push((id, data)),
            Err(rusqlite::Error::QueryReturnedNoRows) => {}
            Err(e) => return Err(db_error(e)),
        }
    }
    Ok((out, last))
}

/// Applies stored rows to a document; an unreadable row is skipped (its
/// bytes stay in the table). Returns how many applied.
fn apply_rows(doc: &Doc, key: &RoomKey, rows: &[StoredRow]) -> usize {
    let mut txn = doc.transact_mut();
    let mut applied = 0;
    for (_, data) in rows {
        match Update::decode_v1(data).map(|u| txn.apply_update(u)) {
            Ok(Ok(())) => applied += 1,
            _ => tracing::warn!(
                addon = %key.addon_id,
                bytes = data.len(),
                "collab store: unreadable update row skipped"
            ),
        }
    }
    applied
}

pub(crate) fn commit_local(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    tx: rusqlite::Transaction<'_>,
    authorization_epoch: Option<u64>,
) -> Result<(), StorageSqlError> {
    match super::hooks::exports() {
        Some(exports) => exports.local_store(key, decl, Some(tx), authorization_epoch),
        #[cfg(test)]
        None => tx
            .commit()
            .map_err(|e| crate::addon::storage_sql_exec::map_sqlite_error(&e)),
        #[cfg(not(test))]
        None => Err(StorageSqlError::Unavailable),
    }
}

/// The authority binds each retry to its authenticated origin and exact
/// input. A second delivery of an Append must return the original digest
/// even when another edit has changed the document in the meantime.
pub struct Receipt {
    operation: [u8; 32],
    request: [u8; 32],
    pub(crate) authorization_epoch: u64,
}

impl Receipt {
    pub(super) fn new(
        peer: &str,
        user: &str,
        id: TraceId,
        input: &CollabApplyInput,
        authorization_epoch: u64,
    ) -> Result<Self, CollabError> {
        let encoded = minicbor::to_vec(input).map_err(|_| CollabError::Invalid)?;
        Ok(Self {
            operation: tentaflow_richdoc::fields_digest(&[
                b"collab.apply",
                peer.as_bytes(),
                user.as_bytes(),
                &id.0,
            ]),
            request: tentaflow_richdoc::fields_digest(&[&encoded]),
            authorization_epoch,
        })
    }

    pub(super) fn result(&self, key: &RoomKey) -> Result<Option<CollabApplyOutput>, CollabError> {
        let pool = pool(key)?;
        let conn = pool.get().map_err(|_| CollabError::Busy)?;
        let record = conn
            .query_row(
                "SELECT request, response FROM __tentaflow_collab_receipts WHERE operation = ?1",
                [self.operation.as_slice()],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        match record {
            None => Ok(None),
            Some((digest, bytes)) if digest == self.request => {
                crate::addon::host_functions::cbor_io::decode_cbor_exact(&bytes)
                    .map(Some)
                    .map_err(|_| CollabError::Corrupt)
            }
            Some(_) => Err(CollabError::Invalid),
        }
    }

    pub(crate) fn insert(
        &self,
        tx: &rusqlite::Transaction<'_>,
        result: CollabApplyOutput,
    ) -> Result<(), StorageSqlError> {
        let response = minicbor::to_vec(result)
            .map_err(|_| StorageSqlError::Internal("write receipt".into()))?;
        tx.execute(
            "INSERT INTO __tentaflow_collab_receipts (operation, request, response, created_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                self.operation.as_slice(),
                self.request.as_slice(),
                response,
                chrono::Utc::now().timestamp_millis()
            ],
        )
        .map_err(|e| crate::addon::storage_sql_exec::map_sqlite_error(&e))?;
        Ok(())
    }

    pub(super) fn remember(
        &self,
        key: &RoomKey,
        decl: &CollabStoreDecl,
        result: CollabApplyOutput,
    ) -> Result<(), CollabError> {
        let pool = pool(key)?;
        let mut conn = pool.writer().map_err(|_| CollabError::Busy)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        self.insert(&tx, result).map_err(CollabError::Write)?;
        commit_local(key, decl, tx, Some(self.authorization_epoch)).map_err(CollabError::Write)
    }
}

/// Batched edits can finish after a disconnect. An explicit editor command
/// also requires its writer to remain open through the transaction.
#[derive(Clone)]
pub(crate) enum WriteGuard<'a> {
    Session(u64),
    Backfill {
        epoch: u64,
        other_docs: &'a [String],
    },
    Archive(&'a crate::addon::files::archive::AccessStamp),
    Live(&'a super::handles::Handle, Option<u64>),
    Apply(&'a Receipt, CollabApplyOutput),
}

impl<'a> WriteGuard<'a> {
    pub(super) fn live(
        handle: &'a super::handles::Handle,
        decl: &CollabStoreDecl,
    ) -> Result<Self, CollabError> {
        if handle.is_closed() || !handle.can_write() {
            return Err(CollabError::Refused("handle_closed"));
        }
        let epoch = write_epoch(
            &handle.room,
            decl,
            &handle.user_id,
            handle.authority.get().map(AsRef::as_ref),
        )?;
        Ok(Self::Live(handle, epoch))
    }
}

pub(super) fn write_epoch(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    author: &str,
    authority: Option<&super::authority::Grant>,
) -> Result<Option<u64>, CollabError> {
    if let Some(grant) = authority {
        return grant.queued_epoch(decl).map(Some);
    }
    let Some(exports) = super::hooks::exports() else {
        #[cfg(test)]
        return Ok(None);
        #[cfg(not(test))]
        return Err(CollabError::Busy);
    };
    let epoch = exports
        .storage_epoch(&key.org_id)
        .ok_or(CollabError::Busy)?;
    if !exports
        .permitted(&key.addon_id, &key.org_id, author, &["collab"])
        .map_err(|_| CollabError::Busy)?
    {
        return Err(CollabError::Refused("collab_write_denied"));
    }
    Ok(Some(epoch))
}

/// Writes update rows in one captured transaction, each run of rows with
/// its author as actor, in the order given, after the addon's `create_row`
/// (by the first author) when the document has no parent row yet. Updates
/// of several authors that build on each other are stored together or not
/// at all.
pub(crate) fn persist(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    runs: &[(&str, &[NewRow])],
    create_row: Option<&CreateRow>,
    guard: Option<WriteGuard<'_>>,
    version: Option<CollabStatement>,
) -> Result<(), CollabError> {
    let Some(&(first_author, _)) = runs.first() else {
        return Ok(());
    };
    #[cfg(test)]
    if injected_failures::take(&key.addon_id, injected_failures::Op::Persist) {
        return Err(CollabError::Busy);
    }
    let node_id = crate::sync::runtime::local_node_id().unwrap_or_default();
    let now = chrono::Utc::now().timestamp_millis();
    let query = format!(
        "INSERT OR IGNORE INTO {} (id, {}, kind, data, author_user_id, node_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        ident(&decl.updates_table),
        ident(&decl.doc_column)
    );
    let statements: Vec<CollabStatement> = runs
        .iter()
        .flat_map(|&(author, rows)| rows.iter().map(move |row| (author, row)))
        .map(|(author, row)| {
            let id = row_id(&key.doc_id, &row.data);
            CollabStatement {
                query: query.clone(),
                params: vec![
                    json!(id),
                    json!(key.doc_id),
                    json!(row.kind as i64),
                    bytes_param(&row.data),
                    json!(author),
                    json!(node_id),
                    json!(now),
                ],
                actor: Some(author.to_string()),
                skip_check: Some(skip_check(decl, &id, &key.doc_id, &row.data)),
            }
        })
        .chain(version)
        .collect();
    let create = create_row.map(|c| {
        (
            c.query.as_str(),
            c.params.as_slice(),
            decl.parent_table.as_str(),
        )
    });
    transaction_for_collab(
        &key.org_id,
        &key.addon_id,
        create,
        &statements,
        Some(CollabTarget {
            key,
            decl,
            materialize: true,
            guard,
        }),
        Some(first_author.to_string()),
    )
    .map(|_| ())
    .map_err(CollabError::Write)
}

/// The capture of an INSERT names a positive SQLite rowid. Only a genuinely
/// missing parent (e.g. a draft) has no physical policy to check yet.
pub(crate) fn parent_rowid(
    conn: &rusqlite::Connection,
    decl: &CollabStoreDecl,
    doc_id: &str,
) -> Result<Option<i64>, CollabError> {
    // A user-defined column named rowid would hide the physical key.
    let sql = format!(
        "SELECT CASE WHEN rowid > 0 AND NOT EXISTS ( \
             SELECT 1 FROM pragma_table_xinfo(?2) WHERE name = 'rowid' COLLATE NOCASE \
         ) THEN rowid END FROM {} WHERE id = ?1",
        ident(&decl.parent_table)
    );
    conn.query_row(&sql, [doc_id, &decl.parent_table], |row| row.get(0))
        .optional()
        .map_err(db_error)
}

/// Whether the document's parent row is stored (`id` is the parent key, as
/// for the legacy backfill).
pub fn parent_exists(key: &RoomKey, decl: &CollabStoreDecl) -> Result<bool, CollabError> {
    let pool = pool(key)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM {} WHERE id = ?1)",
            ident(&decl.parent_table)
        ),
        [&key.doc_id],
        |row| row.get::<_, bool>(0),
    )
    .map_err(db_error)
}

/// Saves the merged state of a document: the cache `load` starts from.
pub fn save_state(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    state: &[u8],
    upto_rowid: i64,
    schema: u32,
) -> Result<(), CollabError> {
    let pool = pool(key)?;
    let conn = pool.writer().map_err(|_| CollabError::Busy)?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(db_error)?;
    tx.execute(
        "INSERT INTO __tentaflow_collab_state (doc_id, state, upto_rowid, schema) \
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT(doc_id) DO UPDATE SET \
         state = excluded.state, upto_rowid = excluded.upto_rowid, schema = excluded.schema",
        rusqlite::params![key.doc_id, state, upto_rowid, schema],
    )
    .map_err(db_error)?;
    commit_local(key, decl, tx, None).map_err(CollabError::Write)
}

/// `synchronous = FULL` on one pooled connection while it lives: a
/// generation a client is greeted with must survive a power loss too, not
/// only a killed process (the pool runs WAL with `NORMAL`).
struct FullSync<'a>(&'a rusqlite::Connection);

impl<'a> FullSync<'a> {
    fn on(conn: &'a rusqlite::Connection) -> Result<Self, CollabError> {
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(db_error)?;
        Ok(Self(conn))
    }
}

impl Drop for FullSync<'_> {
    fn drop(&mut self) {
        let _ = self.0.pragma_update(None, "synchronous", "NORMAL");
    }
}

/// Stores the rebuild generation of a document's room (raised when the
/// room drops updates it fanned out); a lower one never replaces it.
pub fn save_epoch(key: &RoomKey, decl: &CollabStoreDecl, epoch: u64) -> Result<(), CollabError> {
    let pool = pool(key)?;
    let conn = pool.writer().map_err(|_| CollabError::Busy)?;
    let _full = FullSync::on(&conn)?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(db_error)?;
    tx.execute(
        "INSERT INTO __tentaflow_collab_epochs (doc_id, epoch) VALUES (?1, ?2) \
         ON CONFLICT(doc_id) DO UPDATE SET epoch = MAX(epoch, excluded.epoch)",
        rusqlite::params![key.doc_id, epoch as i64],
    )
    .map_err(db_error)?;
    commit_local(key, decl, tx, None).map_err(CollabError::Write)
}

/// Transient store failures a test injects per addon and operation.
#[cfg(test)]
pub(crate) mod injected_failures {
    use std::collections::HashMap;

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub(crate) enum Op {
        /// A batch write, failing with `Busy`.
        Persist,
        /// A room load, failing as SQLite does under a concurrent writer.
        Load,
    }

    static FAILING: parking_lot::Mutex<Option<HashMap<(String, Op), u32>>> =
        parking_lot::Mutex::new(None);

    /// The next `count` operations `op` of `addon_id` fail.
    pub(crate) fn set(addon_id: &str, op: Op, count: u32) {
        FAILING
            .lock()
            .get_or_insert_with(HashMap::new)
            .insert((addon_id.to_owned(), op), count);
    }

    pub(super) fn take(addon_id: &str, op: Op) -> bool {
        let mut failing = FAILING.lock();
        match failing
            .as_mut()
            .and_then(|f| f.get_mut(&(addon_id.to_owned(), op)))
        {
            Some(left) if *left > 0 => {
                *left -= 1;
                true
            }
            _ => false,
        }
    }
}

/// The crash counter fills the high 32 bits of the wire generation.
const MAX_CRASH_GEN: u64 = 0xFFFF_FFFF;

/// Marks the instance's collab store in use by this process and returns its
/// crash counter. The mark of an earlier process still there means it
/// stopped without [`disarm_running`] (crashed or killed): the counter goes
/// up in the same transaction, so it is stored before any room is greeted
/// with it, and never repeats; at its limit the store is refused.
pub fn arm_running(org_id: &str, addon_id: &str) -> Result<u64, CollabError> {
    let pool = get_addon_pool(org_id, addon_id).ok_or(CollabError::NotDeclared)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    let _full = FullSync::on(&conn)?;
    // IMMEDIATE: this transaction reads before it writes, and a deferred one
    // holding a read snapshot fails at once with SQLITE_BUSY when another
    // connection committed meanwhile - busy_timeout does not apply then.
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let crashed: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM __tentaflow_collab_running)",
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let stored: i64 = tx
        .query_row(
            "SELECT crash_gen FROM __tentaflow_collab_crashes WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error)?
        .unwrap_or(0);
    let crash_gen = if crashed {
        // The high half of the wire generation: it never wraps.
        if stored < 0 || stored as u64 >= MAX_CRASH_GEN {
            return Err(CollabError::Refused("crash_gen_exhausted"));
        }
        stored + 1
    } else {
        stored
    };
    if crashed {
        tx.execute(
            "INSERT INTO __tentaflow_collab_crashes (id, crash_gen) VALUES (1, ?1) \
             ON CONFLICT(id) DO UPDATE SET crash_gen = excluded.crash_gen",
            [crash_gen],
        )
        .map_err(db_error)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO __tentaflow_collab_running (id) VALUES (1)",
        [],
    )
    .map_err(db_error)?;
    tx.commit().map_err(db_error)?;
    Ok(crash_gen as u64)
}

/// Clears the mark of [`arm_running`] after an orderly stop wrote every
/// room of the instance.
pub fn disarm_running(org_id: &str, addon_id: &str) -> Result<(), CollabError> {
    let pool = get_addon_pool(org_id, addon_id).ok_or(CollabError::NotDeclared)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    conn.execute("DELETE FROM __tentaflow_collab_running", [])
        .map_err(db_error)?;
    Ok(())
}

/// Records a client id issued for a document; `false` when the id was
/// already issued (a collision the caller retries).
pub fn register_client(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    client_id: u64,
    user_id: &str,
) -> Result<bool, CollabError> {
    let pool = pool(key)?;
    let waiting = crate::services::pipeline_rate::timer("collab.writer_wait", &key.addon_id);
    let mut conn = pool.writer().map_err(|_| CollabError::Busy)?;
    drop(waiting);
    let _timer = crate::services::pipeline_rate::timer("collab.client_id", &key.addon_id);
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO __tentaflow_collab_clients (doc_id, client_id, user_id, issued_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                key.doc_id,
                client_id as i64,
                user_id,
                chrono::Utc::now().timestamp_millis()
            ],
        )
        .map_err(db_error)?;
    commit_local(key, decl, tx, None).map_err(CollabError::Write)?;
    Ok(inserted == 1)
}

/// Whether `client_id` was issued on this node for this document to this
/// user: the condition for a reconnecting tab to keep inserting under it.
pub fn client_of_user(key: &RoomKey, client_id: u64, user_id: &str) -> Result<bool, CollabError> {
    let pool = pool(key)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM __tentaflow_collab_clients \
         WHERE doc_id = ?1 AND client_id = ?2 AND user_id = ?3)",
        rusqlite::params![key.doc_id, client_id as i64, user_id],
        |row| row.get(0),
    )
    .map_err(db_error)
}

/// Parent rows one backfill pass reads.
const BACKFILL_BATCH: usize = 64;
/// Keep both the writer's turn and the encoded updates waiting for it short.
const INITIAL_COMMIT_DOCS: usize = 16;
const INITIAL_COMMIT_BYTES: usize = 256 * 1024;
/// A client id issued this long ago is pruned once the document holds
/// structures under it (its uniqueness is then guarded by the state vector).
const CLIENT_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// A client id that never wrote is pruned after this long: only a tab
/// reconnecting after it would miss the takeover of its old id.
const CLIENT_ABANDONED_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Documents one prune pass inspects per store.
const PRUNE_DOCS_PER_PASS: usize = 32;

/// Columns of the parent table the backfill reads: the text a document had
/// before collaborative editing (plan A.3.2).
const LEGACY_COLUMNS: &[&str] = &["id", "title", "content"];

/// A parent row with text from before collaborative editing: id, title,
/// markdown, owner, created at (Unix milliseconds).
type Legacy = (String, String, String, Option<String>, i64);

/// The query reading parent rows that have text, missing its trailing
/// `AND ...` on `p.id`; `None` when the parent table has no legacy text
/// columns. A document created through a room or `collab_apply` has an
/// empty parent text, so every row read held text from before
/// collaborative editing.
fn legacy_select(
    conn: &rusqlite::Connection,
    decl: &CollabStoreDecl,
) -> Result<Option<String>, CollabError> {
    let columns: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT lower(name) FROM pragma_table_info(?1)")
            .map_err(db_error)?;
        let names = stmt
            .query_map([&decl.parent_table], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(db_error)?;
        names
    };
    let has = |c: &str| columns.iter().any(|n| n == c);
    if !LEGACY_COLUMNS.iter().all(|c| has(c)) {
        return Ok(None);
    }
    let owner = if has("owner_user_id") {
        "p.owner_user_id"
    } else {
        "NULL"
    };
    // Update rows carry Unix milliseconds; a parent row's `created_at` is
    // Unix seconds.
    let created = if has("created_at") {
        "p.created_at * 1000"
    } else {
        "0"
    };
    let live = if has("purged_at") {
        "p.purged_at IS NULL AND "
    } else {
        ""
    };
    Ok(Some(format!(
        "SELECT p.id, COALESCE(p.title, ''), COALESCE(p.content, ''), {owner}, {created} \
         FROM {parent} p \
         WHERE {live}(COALESCE(p.title, '') <> '' OR COALESCE(p.content, '') <> '')",
        parent = ident(&decl.parent_table),
    )))
}

/// The legacy rows whose first update, built from the text THIS node
/// holds, is not stored yet. Other update rows of the document do not
/// count: a peer's first update (its own text) or edits made on it can
/// arrive before this node's backfill, and this node's text must still
/// enter the document beside them.
fn without_own_initial(
    conn: &rusqlite::Connection,
    decl: &CollabStoreDecl,
    rows: Vec<Legacy>,
) -> Result<Vec<Legacy>, CollabError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT EXISTS (SELECT 1 FROM {} WHERE id = ?1)",
            ident(&decl.updates_table)
        ))
        .map_err(db_error)?;
    let mut missing = Vec::new();
    for row in rows {
        let id = tentaflow_richdoc::initial_row_id(&row.0, &row.1, &row.2);
        let stored: bool = stmt.query_row([id], |r| r.get(0)).map_err(db_error)?;
        if !stored {
            missing.push(row);
        }
    }
    Ok(missing)
}

fn read_legacy(
    conn: &rusqlite::Connection,
    query: &str,
    param: &str,
) -> Result<Vec<Legacy>, CollabError> {
    let mut stmt = conn.prepare(query).map_err(db_error)?;
    let rows = stmt
        .query_map([param], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<Legacy>>>())
        .map_err(db_error)?;
    Ok(rows)
}

fn initial_statement(decl: &CollabStoreDecl, legacy: Legacy) -> (String, CollabStatement) {
    let (doc_id, title, md, owner, created_at) = legacy;
    let initial = tentaflow_richdoc::initial_update(&doc_id, &title, &md);
    let author = owner
        .filter(|o| !o.is_empty())
        .unwrap_or_else(|| "system".into());
    let statement = CollabStatement {
        query: format!(
            "INSERT OR IGNORE INTO {} (id, {}, kind, data, author_user_id, node_id, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ),
        params: vec![
            json!(initial.row_id),
            json!(doc_id),
            json!(UpdateKind::Initial as i64),
            bytes_param(&initial.data),
            json!(author),
            // '' on every node: the row is the same wherever it was built.
            json!(""),
            json!(created_at),
        ],
        actor: Some(author),
        skip_check: Some(skip_check(decl, &initial.row_id, &doc_id, &initial.data)),
    };
    (doc_id, statement)
}

/// The pending marks and the captures must commit together, even for
/// parents nobody opens before the next restart.
fn write_initial(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    statements: &[CollabStatement],
    guard: Option<WriteGuard<'_>>,
) -> Result<(), CollabError> {
    transaction_for_collab(
        &key.org_id,
        &key.addon_id,
        None,
        statements,
        Some(CollabTarget {
            key,
            decl,
            materialize: true,
            guard,
        }),
        None,
    )
    .map(|_| ())
    .map_err(CollabError::Write)
}

/// Writes the first update of a legacy document before anything reads or
/// writes it: a room opened before the backfill reached the note would
/// otherwise start from an empty document, its first edit would make the
/// backfill skip the note, and the materialized view would lose the old
/// text. The row is the one the backfill writes (same id, `INSERT OR
/// IGNORE`), so the two paths never write it twice. The document is
/// marked pending in the same transaction: a peer's first update may be in
/// it already, and the view then holds neither text whole until the
/// document is materialized, also after a crash. `true` when it wrote.
fn ensure_initial(key: &RoomKey, decl: &CollabStoreDecl) -> Result<bool, CollabError> {
    let legacy = {
        let pool = pool(key)?;
        let conn = pool.get().map_err(|_| CollabError::Busy)?;
        let Some(select) = legacy_select(&conn, decl)? else {
            return Ok(false);
        };
        let rows = read_legacy(&conn, &format!("{select} AND p.id = ?1"), &key.doc_id)?;
        without_own_initial(&conn, decl, rows)?
    };
    let written = !legacy.is_empty();
    for row in legacy {
        let (_, statement) = initial_statement(decl, row);
        write_initial(key, decl, &[statement], None)?;
    }
    Ok(written)
}

/// Writes the first update of every parent row that has text and whose own
/// first update is not stored, from that text (owner decision D2 a): the
/// row id and the client
/// id are pure functions of (id, title, markdown), so two nodes holding the
/// same text write one row, and nodes holding different text write two rows
/// whose texts end up side by side, never a corrupt document. Runs in
/// batches through the captured path; a row a peer wrote meanwhile is an
/// `INSERT OR IGNORE` no-op. Returns the documents written.
///
/// A document created through a room or `collab_apply` has no parent text
/// and is never taken. A document opened before its turn got the same row
/// from [`ensure_initial`].
pub fn backfill_initial(
    org_id: &str,
    addon_id: &str,
    decl: &Arc<CollabStoreDecl>,
) -> Result<usize, CollabError> {
    let key_of = |doc_id: String| RoomKey {
        org_id: org_id.to_owned(),
        addon_id: addon_id.to_owned(),
        doc_id,
    };
    let pool = pool(&key_of(String::new()))?;
    let select = {
        let conn = pool.get().map_err(|_| CollabError::Busy)?;
        match legacy_select(&conn, decl)? {
            Some(select) => format!("{select} AND p.id > ?1 ORDER BY p.id LIMIT {BACKFILL_BATCH}"),
            None => return Ok(0),
        }
    };
    let mut after = String::new();
    let mut written = 0;
    loop {
        let (batch, last) = {
            let conn = pool.get().map_err(|_| CollabError::Busy)?;
            let rows = read_legacy(&conn, &select, &after)?;
            let last = rows.last().map(|r| r.0.clone());
            (without_own_initial(&conn, decl, rows)?, last)
        };
        let Some(last) = last else {
            break;
        };
        after = last;
        let mut rows = batch.into_iter().peekable();
        while rows.peek().is_some() {
            let epoch = super::hooks::exports()
                .and_then(|exports| exports.backfill_epoch(org_id, addon_id));
            let mut ids = Vec::new();
            let mut statements = Vec::new();
            let mut bytes = 0;
            while let Some(row) = rows.peek() {
                let size = row.1.len() + row.2.len();
                if !ids.is_empty() && bytes + size > INITIAL_COMMIT_BYTES {
                    break;
                }
                bytes += size;
                let (id, statement) = initial_statement(decl, rows.next().expect("peeked"));
                ids.push(id);
                statements.push(statement);
                if epoch.is_none() || ids.len() == INITIAL_COMMIT_DOCS {
                    break;
                }
            }
            if ids.len() > 1 {
                let guard = WriteGuard::Backfill {
                    epoch: epoch.expect("unpartitioned store"),
                    other_docs: &ids[1..],
                };
                match write_initial(&key_of(ids[0].clone()), decl, &statements, Some(guard)) {
                    Ok(()) => {
                        written += ids.len();
                        for id in ids {
                            super::hooks::rows_arrived(&key_of(id), decl, Duration::ZERO);
                        }
                        continue;
                    }
                    // A concurrent policy change can move just one parent.
                    // Resolve every document again against the new policy.
                    Err(CollabError::Write(
                        StorageSqlError::RemoteStorage | StorageSqlError::UnknownAuthority,
                    )) => {}
                    Err(error) => return Err(error),
                }
            }
            for (id, statement) in ids.into_iter().zip(statements) {
                let key = key_of(id);
                match write_initial(&key, decl, &[statement], None) {
                    Ok(()) => {
                        written += 1;
                        super::hooks::rows_arrived(&key, decl, Duration::ZERO);
                    }
                    Err(CollabError::Write(
                        StorageSqlError::RemoteStorage | StorageSqlError::UnknownAuthority,
                    )) => continue,
                    Err(error) => return Err(error),
                }
            }
        }
    }
    report_divergent(org_id, addon_id, decl)?;
    Ok(written)
}

/// Schedules every document whose materialization a previous run left
/// pending (see `mark_materialization_pending`).
fn replay_pending(org_id: &str, addon_id: &str, decl: &Arc<CollabStoreDecl>) {
    let key_of = |doc_id: String| RoomKey {
        org_id: org_id.to_owned(),
        addon_id: addon_id.to_owned(),
        doc_id,
    };
    let docs = pool(&key_of(String::new())).and_then(|pool| {
        let conn = pool.get().map_err(|_| CollabError::Busy)?;
        let mut stmt = conn
            .prepare("SELECT doc_id FROM __tentaflow_collab_pending")
            .map_err(db_error)?;
        let docs = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(db_error)?;
        Ok(docs)
    });
    match docs {
        Ok(docs) => {
            if !docs.is_empty() {
                tracing::info!(addon = %addon_id, docs = docs.len(), "collab: materializations left pending resumed");
            }
            for doc_id in docs {
                super::materialize::schedule(
                    &key_of(doc_id),
                    decl,
                    super::materialize::LEDGER_DELAY,
                );
            }
        }
        Err(e) => {
            tracing::warn!(addon = %addon_id, error = e.kind(), "collab: pending materializations not read")
        }
    }
}

/// The pending mark of a document's materialization, if any.
pub fn pending_mark(key: &RoomKey) -> Result<Option<i64>, CollabError> {
    let pool = pool(key)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    let mut statement = conn
        .prepare_cached("SELECT seq FROM __tentaflow_collab_pending WHERE doc_id = ?1")
        .map_err(db_error)?;
    statement
        .query_row([&key.doc_id], |row| row.get(0))
        .optional()
        .map_err(db_error)
}

/// Retire the marks for one successful export in one WAL commit. A mark
/// advanced by a concurrent write must survive the entire batch.
pub(super) fn clear_pending_marks<'a>(
    org_id: &str,
    addon_id: &str,
    marks: impl IntoIterator<Item = (&'a str, i64)>,
) {
    let mut marks = marks.into_iter().peekable();
    if marks.peek().is_none() {
        return;
    }
    let cleared = (|| {
        let pool = get_addon_pool(org_id, addon_id).ok_or(CollabError::NotDeclared)?;
        let mut conn = pool.writer().map_err(|_| CollabError::Busy)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        {
            let mut statement = tx
                .prepare_cached(
                    "DELETE FROM __tentaflow_collab_pending WHERE doc_id = ?1 AND seq = ?2",
                )
                .map_err(db_error)?;
            for (doc_id, seq) in marks {
                statement.execute((doc_id, seq)).map_err(db_error)?;
            }
        }
        tx.commit().map_err(db_error)
    })();
    if let Err(e) = cleared {
        tracing::debug!(addon = %addon_id, error = e.kind(), "collab: pending materialization marks not cleared");
    }
}

/// Runs [`backfill_initial`] in the background (instance start).
pub fn spawn_backfill(org_id: String, addon_id: String, decl: CollabStoreDecl) {
    let decl = Arc::new(decl);
    super::run_blocking(move || {
        let started = std::time::Instant::now();
        replay_pending(&org_id, &addon_id, &decl);
        match backfill_initial(&org_id, &addon_id, &decl) {
            Ok(0) => {}
            Ok(n) => tracing::info!(
                addon = %addon_id,
                docs = n,
                ms = started.elapsed().as_millis() as u64,
                "collab: first updates written for documents from before collaborative editing"
            ),
            Err(e) => {
                tracing::warn!(addon = %addon_id, error = e.kind(), "collab: first-update backfill failed")
            }
        }
    });
}

/// First updates (`kind = 0`) one document has.
pub fn initial_rows(key: &RoomKey, decl: &CollabStoreDecl) -> Result<i64, CollabError> {
    let pool = pool(key)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM {} WHERE {} = ?1 AND kind = 0",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ),
        [&key.doc_id],
        |row| row.get(0),
    )
    .map_err(db_error)
}

/// Logs how many documents hold more than one first update: nodes that
/// migrated with different text (D2 a). Ids only, never text.
fn report_divergent(
    org_id: &str,
    addon_id: &str,
    decl: &CollabStoreDecl,
) -> Result<(), CollabError> {
    let pool = get_addon_pool(org_id, addon_id).ok_or(CollabError::NotDeclared)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    let divergent: Vec<String> = {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {doc} FROM {updates} WHERE kind = 0 GROUP BY {doc} \
                 HAVING COUNT(*) > 1 ORDER BY {doc}",
                doc = ident(&decl.doc_column),
                updates = ident(&decl.updates_table)
            ))
            .map_err(db_error)?;
        let ids = stmt
            .query_map([], |row| row.get(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(db_error)?;
        ids
    };
    if !divergent.is_empty() {
        tracing::warn!(
            addon = %addon_id,
            docs = divergent.len(),
            ids = ?divergent.iter().take(16).collect::<Vec<_>>(),
            "collab: documents with more than one first update (nodes migrated with different text)"
        );
    }
    Ok(())
}

/// Prunes `__tentaflow_collab_clients` of one store. An entry goes when no
/// open handle holds its client id and either (a) it is older than
/// [`CLIENT_RETENTION_MS`] and the document's stored updates hold
/// structures under it - a new id is then refused by the state vector, so
/// the entry guards nothing - or (b) it is older than
/// [`CLIENT_ABANDONED_MS`] (an id that never wrote). Returns entries removed.
pub fn prune_clients(
    org_id: &str,
    addon_id: &str,
    decl: &CollabStoreDecl,
    held: &HashSet<u64>,
    now_ms: i64,
) -> Result<usize, CollabError> {
    let pool = get_addon_pool(org_id, addon_id).ok_or(CollabError::NotDeclared)?;
    let candidates: Vec<(String, u64, i64)> =
        {
            let conn = pool.get().map_err(|_| CollabError::Busy)?;
            // Process retries can outlive a mesh session. Keep a week of
            // responses, while avoiding a write lock on stores without receipts.
            let cutoff = now_ms.saturating_sub(7 * 24 * 60 * 60 * 1000);
            let expired: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM __tentaflow_collab_receipts WHERE created_at_ms < ?1)",
            [cutoff], |row| row.get(0),
        ).map_err(db_error)?;
            if expired {
                conn.execute(
                    "DELETE FROM __tentaflow_collab_receipts WHERE created_at_ms < ?1",
                    [cutoff],
                )
                .map_err(db_error)?;
            }
            let mut stmt = conn
                .prepare(
                    "SELECT doc_id, client_id, issued_ms FROM __tentaflow_collab_clients \
                 WHERE issued_ms < ?1 ORDER BY doc_id",
                )
                .map_err(db_error)?;
            let rows = stmt
                .query_map([now_ms - CLIENT_RETENTION_MS], |row| {
                    Ok((row.get(0)?, row.get::<_, i64>(1)? as u64, row.get(2)?))
                })
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
                .map_err(db_error)?;
            rows
        };
    let mut by_doc: Vec<(String, Vec<(u64, i64)>)> = Vec::new();
    for (doc_id, client_id, issued_ms) in candidates {
        if held.contains(&client_id) {
            continue;
        }
        match by_doc.last_mut() {
            Some((d, list)) if *d == doc_id => list.push((client_id, issued_ms)),
            _ => by_doc.push((doc_id, vec![(client_id, issued_ms)])),
        }
    }
    let mut removed = 0;
    for (doc_id, clients) in by_doc.into_iter().take(PRUNE_DOCS_PER_PASS) {
        let key = RoomKey {
            org_id: org_id.to_owned(),
            addon_id: addon_id.to_owned(),
            doc_id,
        };
        let sv = load(&key, decl)?.doc.transact().state_vector();
        let conn = pool.get().map_err(|_| CollabError::Busy)?;
        for (client_id, issued_ms) in clients {
            let wrote = sv.contains_client(&yrs::ClientID::new(client_id));
            if wrote || issued_ms < now_ms - CLIENT_ABANDONED_MS {
                removed += conn
                    .execute(
                        "DELETE FROM __tentaflow_collab_clients WHERE doc_id = ?1 AND client_id = ?2",
                        rusqlite::params![key.doc_id, client_id as i64],
                    )
                    .map_err(db_error)?;
            }
        }
    }
    Ok(removed)
}
