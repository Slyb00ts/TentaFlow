// =============================================================================
// File: collab/versions.rs - version history of a collab document. A version
//       is a Yjs snapshot (delete set and state vector) of the live document
//       at a moment everything in it was stored, kept in the store's
//       `versions_table` (written by Core only, replicated). Its state is
//       rebuilt from the update rows on a document that keeps deleted
//       content, so the rows are compacted only by merging without garbage
//       collection and by an explicit list of row ids (invariant Z7). Also
//       renders the source mode's preview.
// Example: let state = versions::state_of(&key, &decl, &version_id)?;
// =============================================================================

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use rusqlite::OptionalExtension;
use serde_json::json;
use tentaflow_sdk_spec::protocol::collab::{
    COLLAB_PART_PENDING_MAX_BYTES, COLLAB_PREVIEW_BLOCKS_MAX, COLLAB_VERSIONS_MAX,
};
use tentaflow_sdk_spec::{CollabTaskError, VersionAuthor, VersionEntry, VersionKind};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::{Encoder, EncoderV1};
use yrs::{Doc, IdSet, OffsetKind, Options, ReadTxn, Snapshot, StateVector, Transact, Update};

use super::store::{bytes_param, db_error, ident, pool};
use super::{CollabError, CollabStoreDecl, RoomKey};
use crate::addon::storage_sql_exec::{transaction_for_collab, CollabStatement, CollabTarget};

/// Columns of a versions table besides the document column
/// (`[[collab_store]] doc_column`).
pub const VERSION_COLUMNS: &[&str] = &[
    "id",
    "kind",
    "snapshot",
    "authors",
    "ins_chars",
    "del_chars",
    "restored_from",
    "name",
    "name_ms",
    "name_by",
    "node_id",
    "created_at",
];

/// An open room records a version once its document sat this long without
/// an edit of this node.
pub const VERSION_IDLE: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Update bytes a version is rebuilt from at most.
pub const REBUILD_INPUT_MAX_BYTES: usize = 32 * 1024 * 1024;
/// A version state or a preview the browser takes: one frame whose `Part`
/// messages stay within what a browser holds unfinished, with room for the
/// frame's keys.
pub const STATE_MAX_BYTES: usize = COLLAB_PART_PENDING_MAX_BYTES - 64 * 1024;
/// Characters of a version name.
pub const NAME_MAX_CHARS: usize = 120;
/// Authors one version lists.
const AUTHORS_MAX: usize = 64;
/// Version states kept in memory: a browser comparing versions asks for the
/// same few again.
const CACHED_STATES: usize = 4;

/// The row id of a version of `doc_id`: hex digest of a label, the document
/// and the encoded snapshot, so the same state recorded on two nodes is
/// one row.
pub fn version_id(doc_id: &str, snapshot: &[u8]) -> String {
    hex::encode(tentaflow_richdoc::fields_digest(&[
        b"tentaflow.collab.version.v1",
        doc_id.as_bytes(),
        snapshot,
    ]))
}

/// The table of a store's versions, or `NotDeclared`.
fn table(decl: &CollabStoreDecl) -> Result<&str, CollabError> {
    decl.versions_table
        .as_deref()
        .ok_or(CollabError::NotDeclared)
}

/// What a recorded version carries besides its snapshot.
pub struct NewVersion<'a> {
    pub kind: VersionKind,
    /// The version a restore wrote back.
    pub restored_from: Option<&'a str>,
    /// A name given by `MarkVersion`, and its user.
    pub name: Option<(&'a str, &'a str)>,
    /// The user the replicated write is captured for.
    pub actor: Option<&'a str>,
}

/// The newest version of a document: its id, snapshot and time.
struct Newest {
    id: String,
    snapshot: Snapshot,
    created_at: i64,
}

fn newest(
    conn: &rusqlite::Connection,
    key: &RoomKey,
    decl: &CollabStoreDecl,
) -> Result<Option<Newest>, CollabError> {
    let row: Option<(String, Vec<u8>, i64)> = conn
        .query_row(
            &format!(
                "SELECT id, snapshot, created_at FROM {} WHERE {} = ?1 \
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                ident(table(decl)?),
                ident(&decl.doc_column)
            ),
            [&key.doc_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(db_error)?;
    row.map(|(id, bytes, created_at)| {
        Ok(Newest {
            id,
            snapshot: Snapshot::decode_v1(&bytes).map_err(|_| CollabError::Corrupt)?,
            created_at,
        })
    })
    .transpose()
}

/// Wall clocks do not order concurrent edits across nodes. Walk the log
/// backwards until it accounts for the insertions and deletions between
/// the two snapshots. A later write may already be in the log.
fn contributing_authors(
    conn: &rusqlite::Connection,
    key: &RoomKey,
    decl: &CollabStoreDecl,
    previous: Option<&Snapshot>,
    current: &Snapshot,
    pending: Option<(&[u8], &str)>,
) -> Result<BTreeSet<String>, CollabError> {
    let mut inserted = IdSet::new();
    for (&client, &end) in current.state_map.iter() {
        let start = previous.map_or(0, |p| p.state_map.get(&client));
        if start < end {
            inserted.insert(yrs::ID::new(client, start), end - start);
        }
    }
    let mut deleted = current.delete_set.clone();
    if let Some(previous) = previous {
        deleted.diff_with(&previous.delete_set);
    }
    let mut authors = BTreeSet::new();
    // A write and its version share one commit. Account for the new update
    // before consulting the older rows visible to the reader.
    if let Some((bytes, actor)) = pending {
        let update = Update::decode_v1(bytes).map_err(|_| CollabError::Corrupt)?;
        inserted.diff_with(&update.insertions(true));
        deleted.diff_with(update.delete_set());
        authors.insert(actor.to_owned());
        if inserted.is_empty() && deleted.is_empty() {
            return Ok(authors);
        }
    }
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT author_user_id, data FROM {} WHERE {} = ?1 ORDER BY rowid DESC",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ))
        .map_err(db_error)?;
    let mut rows = stmt.query([&key.doc_id]).map_err(db_error)?;
    while authors.len() < AUTHORS_MAX && !(inserted.is_empty() && deleted.is_empty()) {
        let Some(row) = rows.next().map_err(db_error)? else {
            break;
        };
        let data = row
            .get_ref(1)
            .map_err(db_error)?
            .as_blob()
            .map_err(|_| CollabError::Corrupt)?;
        let Ok(update) = Update::decode_v1(data) else {
            continue;
        };
        let additions = update.insertions(true);
        if inserted.intersect(&additions).is_empty()
            && deleted.intersect(update.delete_set()).is_empty()
        {
            continue;
        }
        inserted.diff_with(&additions);
        deleted.diff_with(update.delete_set());
        if let Some(author) = row
            .get::<_, Option<String>>(0)
            .map_err(db_error)?
            .filter(|s| !s.is_empty())
        {
            authors.insert(author);
        }
    }
    Ok(authors)
}

pub(super) fn statement(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    snapshot: &Snapshot,
    version: NewVersion<'_>,
    pending: Option<(&[u8], &str)>,
) -> Result<Option<CollabStatement>, CollabError> {
    let table = table(decl)?;
    let bytes = canonical_v1(snapshot);
    let id = version_id(&key.doc_id, &bytes);
    let pool = pool(key)?;
    let (prev, authors) = {
        let conn = pool.get().map_err(|_| CollabError::Busy)?;
        let prev = newest(&conn, key, decl)?;
        if prev.as_ref().is_some_and(|p| p.id == id) && version.name.is_none() {
            return Ok(None);
        }
        let authors = contributing_authors(
            &conn,
            key,
            decl,
            prev.as_ref().map(|p| &p.snapshot),
            snapshot,
            pending,
        )?;
        (prev, authors)
    };
    let (ins, del) = changed_units(prev.as_ref().map(|p| &p.snapshot), snapshot);
    let authors_cbor = minicbor::to_vec(&authors).map_err(|_| CollabError::Corrupt)?;
    let node_id = crate::sync::runtime::local_node_id().unwrap_or_default();
    // A restore and its checkpoint can be written within one millisecond.
    let now = chrono::Utc::now().timestamp_millis().max(
        prev.as_ref()
            .map_or(i64::MIN, |p| p.created_at.saturating_add(1)),
    );
    let (name, name_ms, name_by) = match version.name {
        Some((name, by)) => (json!(name), now, by),
        None => (json!(null), 0, ""),
    };
    // One upsert, the same on every node: the row recorded first keeps the
    // facts of the version, the newest naming its name. Every value of the
    // SET is read from the stored row as it was, so the order the writes
    // arrive in does not matter.
    let first = format!(
        "(excluded.created_at, excluded.node_id) < ({t}.created_at, {t}.node_id)",
        t = ident(table)
    );
    let renamed = format!(
        "(excluded.name_ms, excluded.name_by, COALESCE(excluded.name, '')) > \
         ({t}.name_ms, {t}.name_by, COALESCE({t}.name, ''))",
        t = ident(table)
    );
    let query = format!(
        "INSERT INTO {t} (id, {doc}, kind, snapshot, authors, ins_chars, del_chars, restored_from, \
         name, name_ms, name_by, node_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
         ON CONFLICT(id) DO UPDATE SET \
         kind = CASE WHEN {first} THEN excluded.kind ELSE {t}.kind END, \
         authors = CASE WHEN {first} THEN excluded.authors ELSE {t}.authors END, \
         ins_chars = CASE WHEN {first} THEN excluded.ins_chars ELSE {t}.ins_chars END, \
         del_chars = CASE WHEN {first} THEN excluded.del_chars ELSE {t}.del_chars END, \
         restored_from = CASE WHEN {first} THEN excluded.restored_from ELSE {t}.restored_from END, \
         node_id = CASE WHEN {first} THEN excluded.node_id ELSE {t}.node_id END, \
         created_at = CASE WHEN {first} THEN excluded.created_at ELSE {t}.created_at END, \
         name = CASE WHEN {renamed} THEN excluded.name ELSE {t}.name END, \
         name_ms = CASE WHEN {renamed} THEN excluded.name_ms ELSE {t}.name_ms END, \
         name_by = CASE WHEN {renamed} THEN excluded.name_by ELSE {t}.name_by END \
         WHERE {first} OR {renamed}",
        t = ident(table),
        doc = ident(&decl.doc_column),
    );
    let statement = CollabStatement {
        query,
        params: vec![
            json!(id),
            json!(key.doc_id),
            json!(version.kind as i64),
            bytes_param(&bytes),
            bytes_param(&authors_cbor),
            json!(ins),
            json!(del),
            json!(version.restored_from),
            name,
            json!(name_ms),
            json!(name_by),
            json!(node_id),
            json!(now),
        ],
        actor: version
            .actor
            .map(str::to_string)
            .or_else(|| authors.first().cloned()),
        skip_check: None,
    };
    Ok(Some(statement))
}

/// Standalone checkpoints and names require their own admission at commit.
pub fn record(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    snapshot: &Snapshot,
    version: NewVersion<'_>,
    via: Option<&super::handles::Handle>,
) -> Result<bool, CollabError> {
    let Some(statement) = statement(key, decl, snapshot, version, None)? else {
        return Ok(false);
    };
    let actor = statement.actor.clone();
    let changed = transaction_for_collab(
        &key.org_id,
        &key.addon_id,
        None,
        std::slice::from_ref(&statement),
        Some(CollabTarget {
            key,
            decl,
            materialize: false,
            guard: via
                .map(|handle| super::store::WriteGuard::live(handle, decl))
                .transpose()?,
        }),
        actor,
    )
    .map_err(CollabError::Write)?;
    Ok(changed > 0)
}

/// Whether two snapshots describe the same document state, whatever order
/// or range split their encodings used.
pub fn same_snapshot(a: &Snapshot, b: &Snapshot) -> bool {
    canonical_v1(a) == canonical_v1(b)
}

/// `snapshot` in the Yjs v1 snapshot encoding with every client in
/// ascending order. yrs writes the state vector in its hash map's order, so
/// the same snapshot encoded on two nodes could get two version ids.
pub(super) fn canonical_v1(snapshot: &Snapshot) -> Vec<u8> {
    use yrs::encoding::write::Write;
    let mut clients: Vec<_> = snapshot.delete_set.iter().map(|(c, _)| *c).collect();
    clients.sort_by_key(|c| c.get());
    clients.dedup();
    let deleted: Vec<_> = clients
        .into_iter()
        .map(|c| (c, ranges_of(&snapshot.delete_set, &c)))
        .filter(|(_, ranges)| !ranges.is_empty())
        .collect();
    let mut out = Vec::new();
    out.write_var(deleted.len() as u32);
    for (client, ranges) in &deleted {
        out.write_var(client.get());
        out.write_var(ranges.len() as u32);
        for r in ranges {
            out.write_var(r.start);
            out.write_var(r.end - r.start);
        }
    }
    let mut seen: Vec<_> = snapshot.state_map.iter().map(|(c, &k)| (*c, k)).collect();
    seen.sort_by_key(|(c, _)| c.get());
    out.write_var(seen.len() as u32);
    for (client, clock) in seen {
        out.write_var(client.get());
        out.write_var(clock);
    }
    out
}

/// Units (UTF-16 characters, one per element and formatting change) that
/// became visible since `prev`, and those visible in `prev` that are gone,
/// from the two snapshots alone.
fn changed_units(prev: Option<&Snapshot>, cur: &Snapshot) -> (u32, u32) {
    let empty_sv = StateVector::default();
    let empty_ds = IdSet::new();
    let (prev_sv, prev_ds) = prev.map_or((&empty_sv, &empty_ds), |p| (&p.state_map, &p.delete_set));
    let mut ins: u64 = 0;
    let mut del: u64 = 0;
    for (client, &clock) in cur.state_map.iter() {
        let before = prev_sv.get(client);
        let deleted = ranges_of(&cur.delete_set, client);
        let was_deleted = ranges_of(prev_ds, client);
        let added = before.min(clock)..clock;
        ins += total(&minus(&[added], &deleted));
        let visible_before = minus(&[0..before], &was_deleted);
        del += total(&intersect(&visible_before, &deleted));
    }
    (
        u32::try_from(ins).unwrap_or(u32::MAX),
        u32::try_from(del).unwrap_or(u32::MAX),
    )
}

/// The clock ranges of one client in a set, sorted and merged.
fn ranges_of(set: &IdSet, client: &yrs::block::ClientID) -> Vec<Range<u32>> {
    let mut out: Vec<Range<u32>> = set
        .iter()
        .filter(|(c, _)| *c == client)
        .flat_map(|(_, ranges)| ranges.iter().cloned().collect::<Vec<_>>())
        .filter(|r| r.start < r.end)
        .collect();
    out.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<u32>> = Vec::with_capacity(out.len());
    for r in out {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    merged
}

/// `a` without `b`; both sorted and merged.
fn minus(a: &[Range<u32>], b: &[Range<u32>]) -> Vec<Range<u32>> {
    let mut out = Vec::new();
    for r in a {
        let mut start = r.start;
        for cut in b {
            if cut.end <= start || cut.start >= r.end {
                continue;
            }
            if cut.start > start {
                out.push(start..cut.start);
            }
            start = start.max(cut.end);
        }
        if start < r.end {
            out.push(start..r.end);
        }
    }
    out
}

/// `a` within `b`; both sorted and merged.
fn intersect(a: &[Range<u32>], b: &[Range<u32>]) -> Vec<Range<u32>> {
    let mut out = Vec::new();
    for r in a {
        for c in b {
            let start = r.start.max(c.start);
            let end = r.end.min(c.end);
            if start < end {
                out.push(start..end);
            }
        }
    }
    out
}

fn total(ranges: &[Range<u32>]) -> u64 {
    ranges.iter().map(|r| u64::from(r.end - r.start)).sum()
}

/// The document's versions as the browser sees them: the number of the
/// newest (`head`) and, when `entries` is asked for, up to
/// [`COLLAB_VERSIONS_MAX`] of them, newest first. Numbers count from the
/// oldest (1) in (created_at, id) order, the same on every node.
pub fn list(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    entries: bool,
    names: &dyn Fn(&str) -> String,
) -> Result<(u32, Vec<VersionEntry>), CollabError> {
    let Some(table) = decl.versions_table.as_deref() else {
        return Ok((0, Vec::new()));
    };
    let pool = pool(key)?;
    let conn = pool.get().map_err(|_| CollabError::Busy)?;
    if !entries {
        let head: i64 = conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM {} WHERE {} = ?1",
                    ident(table),
                    ident(&decl.doc_column)
                ),
                [&key.doc_id],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        return Ok((u32::try_from(head).unwrap_or(u32::MAX), Vec::new()));
    }
    let mut stmt = conn
        .prepare(&format!(
            "SELECT id, kind, authors, ins_chars, del_chars, restored_from, name, created_at \
             FROM {} WHERE {} = ?1 ORDER BY created_at, id",
            ident(table),
            ident(&decl.doc_column)
        ))
        .map_err(db_error)?;
    type Row = (
        String,
        i64,
        Vec<u8>,
        i64,
        i64,
        Option<String>,
        Option<String>,
        i64,
    );
    let rows: Vec<Row> = stmt
        .query_map([&key.doc_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })
        .map_err(db_error)?
        .collect::<Result<_, _>>()
        .map_err(db_error)?;
    let numbers: HashMap<&str, u32> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.0.as_str(), i as u32 + 1))
        .collect();
    let head = rows.len() as u32;
    let mut known: HashMap<String, String> = HashMap::new();
    let mut out = Vec::with_capacity(rows.len().min(COLLAB_VERSIONS_MAX));
    for (i, (id, kind, authors, ins, del, restored_from, name, created_at)) in
        rows.iter().enumerate().rev().take(COLLAB_VERSIONS_MAX)
    {
        let authors: Vec<String> = minicbor::decode(authors).unwrap_or_default();
        let authors = authors
            .into_iter()
            .map(|user_id| {
                let name = known
                    .entry(user_id.clone())
                    .or_insert_with(|| names(&user_id))
                    .clone();
                VersionAuthor {
                    tone: super::presence::tone_of(&user_id),
                    user_id,
                    name,
                }
            })
            .collect();
        out.push(VersionEntry {
            id: id.clone(),
            number: i as u32 + 1,
            kind: match kind {
                1 => VersionKind::Restore,
                2 => VersionKind::Write,
                _ => VersionKind::Session,
            },
            name: name.clone(),
            created_ms: u64::try_from(*created_at).unwrap_or(0),
            authors,
            ins: u32::try_from(*ins).unwrap_or(0),
            del: u32::try_from(*del).unwrap_or(0),
            restored_from: restored_from
                .as_deref()
                .and_then(|from| numbers.get(from).copied()),
        });
    }
    Ok((head, out))
}

/// Rebuilt version states, newest last.
fn cache() -> &'static Mutex<VecDeque<(String, Arc<Vec<u8>>)>> {
    static CACHE: OnceLock<Mutex<VecDeque<(String, Arc<Vec<u8>>)>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The state of one version of the document, as a Yjs v1 update of a fresh
/// document. The version row is read every time, so a purged document or
/// another document's version id is `NotFound` even when its state is
/// cached. `NotReady`: this node does not hold every update the version was
/// recorded on yet.
pub fn state_of(
    key: &RoomKey,
    decl: &CollabStoreDecl,
    version_id: &str,
) -> Result<Arc<Vec<u8>>, CollabTaskError> {
    let table = decl
        .versions_table
        .as_deref()
        .ok_or(CollabTaskError::NotFound)?;
    let pool = pool(key).map_err(|_| CollabTaskError::Failed)?;
    let pooled = pool.get().map_err(|_| CollabTaskError::RateLimited)?;
    let conn = pooled
        .unchecked_transaction()
        .map_err(|_| CollabTaskError::Failed)?;
    let snapshot: Vec<u8> = conn
        .query_row(
            &format!(
                "SELECT snapshot FROM {} WHERE id = ?1 AND {} = ?2",
                ident(table),
                ident(&decl.doc_column)
            ),
            rusqlite::params![version_id, key.doc_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CollabTaskError::Failed)?
        .ok_or(CollabTaskError::NotFound)?;
    let cache_key = format!(
        "{}\u{0}{}\u{0}{}\u{0}{}",
        key.org_id, key.addon_id, key.doc_id, version_id
    );
    if let Some((_, state)) = cache().lock().iter().find(|(k, _)| *k == cache_key) {
        return Ok(state.clone());
    }
    let snapshot = Snapshot::decode_v1(&snapshot).map_err(|_| CollabTaskError::Failed)?;
    let doc = rebuild(&conn, key, decl)?;
    drop(conn);
    let state = {
        let txn = doc.transact();
        let have = txn.state_vector();
        if snapshot
            .state_map
            .iter()
            .any(|(client, &clock)| have.get(client) < clock)
        {
            return Err(CollabTaskError::NotReady);
        }
        let mut encoder = EncoderV1::new();
        txn.encode_state_from_snapshot(&snapshot, &mut encoder)
            .map_err(|_| CollabTaskError::Failed)?;
        encoder.to_vec()
    };
    if state.len() > STATE_MAX_BYTES {
        return Err(CollabTaskError::TooLarge);
    }
    let state = Arc::new(state);
    let mut cached = cache().lock();
    cached.retain(|(k, _)| *k != cache_key);
    if cached.len() >= CACHED_STATES {
        cached.pop_front();
    }
    cached.push_back((cache_key, state.clone()));
    Ok(state)
}

/// Every update row of the document applied to a document that keeps
/// deleted content (`skip_gc`), which a snapshot reads its past state from.
/// The live room's document drops it, so it cannot.
fn rebuild(
    conn: &rusqlite::Connection,
    key: &RoomKey,
    decl: &CollabStoreDecl,
) -> Result<Doc, CollabTaskError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT data FROM {} WHERE {} = ?1 ORDER BY rowid",
            ident(&decl.updates_table),
            ident(&decl.doc_column)
        ))
        .map_err(|_| CollabTaskError::Failed)?;
    let mut rows = stmt
        .query([&key.doc_id])
        .map_err(|_| CollabTaskError::Failed)?;
    let mut options = Options::default();
    options.skip_gc = true;
    options.offset_kind = OffsetKind::Utf16;
    let doc = Doc::with_options(options);
    let mut txn = doc.transact_mut();
    let mut read = 0usize;
    while let Some(row) = rows.next().map_err(|_| CollabTaskError::Failed)? {
        let data = row
            .get_ref(0)
            .ok()
            .and_then(|v| v.as_blob().ok())
            .ok_or(CollabTaskError::Failed)?;
        read += data.len();
        if read > REBUILD_INPUT_MAX_BYTES {
            return Err(CollabTaskError::TooLarge);
        }
        // An unreadable row is skipped as when the room loads; the check of
        // the state vector then tells whether the version is complete.
        if let Ok(update) = Update::decode_v1(data) {
            let _ = txn.apply_update(update);
        }
    }
    drop(txn);
    Ok(doc)
}

/// The source mode's preview: the document `text` renders to, as a Yjs v1
/// update of a fresh document, and the source line each top-level block
/// starts at.
pub fn preview(text: &str) -> Result<(Vec<u8>, Vec<u32>), CollabTaskError> {
    if text.len() > tentaflow_sdk_spec::protocol::collab::COLLAB_NOTE_MAX_BYTES {
        return Err(CollabTaskError::TooLarge);
    }
    let (body, lines) = tentaflow_richdoc::parse_with_lines(text);
    if lines.len() > COLLAB_PREVIEW_BLOCKS_MAX {
        return Err(CollabTaskError::TooLarge);
    }
    let doc = tentaflow_richdoc::new_ydoc(None);
    let state = {
        let mut txn = doc.transact_mut();
        tentaflow_richdoc::to_ydoc(&mut txn, "", &body, tentaflow_richdoc::Order::Forward);
        txn.encode_state_as_update_v1(&StateVector::default())
    };
    if state.len() > STATE_MAX_BYTES {
        return Err(CollabTaskError::TooLarge);
    }
    Ok((state, lines))
}

/// Whether `name` may name a version.
pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= NAME_MAX_CHARS
}
