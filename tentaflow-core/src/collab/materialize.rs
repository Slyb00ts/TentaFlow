// =============================================================================
// File: collab/materialize.rs - the materializer: turns a document into what
//       the addon's view holds (title, canonical markdown, state vector,
//       digest, word count, schema) and hands it to the addon's
//       `on_collab_materialize` export (owner decision D3 b), which writes
//       the view and its indexes. Debounced per document: 2 s after an open
//       room went quiet, 1 s after rows came through the ledger without a
//       room, at once after a room was released or first updates were
//       backfilled; never more than 10 s behind a document that keeps
//       changing. A batch the addon refuses is offered again after 5 s,
//       doubling up to 15 min while it keeps failing (a store too busy to
//       read the document: again after 1 s); from the third
//       failure its open rooms show the note as not indexed. A document past
//       the note size limit is never handed over (the addon could not store
//       it): its room shows it full and not indexed until it changes. An
//       unchanged digest and title are not sent again. The transaction
//       that writes a document's update rows marks it pending on disk
//       (`__tentaflow_collab_pending`); the mark goes once the addon stored
//       the view (or the document needs none), and marks a crash left are
//       scheduled at the next instance start. Shutdown tries each pending
//       document once and none still in its retry pause. Logs carry ids,
//       counts and lengths, never text.
// Example: materialize::schedule(&key, &decl, materialize::ROOM_IDLE);
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tentaflow_sdk_spec::protocol::collab::COLLAB_NOTE_MAX_BYTES;
use tentaflow_sdk_spec::{CollabMaterializeInput, CollabMaterialized, Hash32};
use yrs::updates::encoder::Encode;
use yrs::{Doc, ReadTxn, Transact};

use super::{global, hooks, run_blocking, store, CollabError, CollabStoreDecl, RoomKey};

/// An open room's document is materialized once it was quiet this long.
pub const ROOM_IDLE: Duration = Duration::from_secs(2);
/// Rows delivered through the ledger without a room are collected this long.
pub const LEDGER_DELAY: Duration = Duration::from_secs(1);
/// A document that keeps changing is materialized at least this often.
const MAX_WAIT: Duration = Duration::from_secs(10);
/// An addon that did not store a materialization is asked again after
/// this, doubled for every further failure...
const RETRY_DELAY: Duration = Duration::from_secs(5);
/// ...up to this.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(15 * 60);
/// Failures after which the document's room shows it as not indexed.
const UNINDEXED_AFTER: u32 = 3;
/// A document whose rows the store could not read for now is read again
/// after this.
const STORE_RETRY_DELAY: Duration = Duration::from_secs(1);
/// Documents one export call carries...
const DOCS_PER_CALL: usize = 32;
/// ...and markdown bytes, so one call stays within what the guest reads.
const BYTES_PER_CALL: usize = 4 * 1024 * 1024;
/// Documents whose last materialization is remembered to skip resending.
const SENT_CAPACITY: usize = 8192;

/// What the addon was handed last for a document: everything it keys its
/// work by. The same again is not sent; a newer row that moves the
/// once-only work to another node (`authored_here`) or turns a backfill
/// into an edit (`edited`) is.
type Sent = (Hash32, String, bool, bool, u64);

fn sent_key(doc: &CollabMaterialized) -> Sent {
    (
        doc.content_sha256,
        doc.title.clone(),
        doc.authored_here,
        doc.edited,
        doc.update_count,
    )
}

struct Pending {
    decl: Arc<CollabStoreDecl>,
    due: Instant,
    first: Instant,
}

#[derive(Default)]
struct State {
    pending: HashMap<RoomKey, Pending>,
    /// Addon instances with an export call running; one at a time each.
    running: HashSet<(String, String)>,
    /// Last [`Sent`] handed to the addon per document.
    sent: HashMap<RoomKey, Sent>,
    /// Documents the addon failed to store: failures in a row and the
    /// earliest next attempt, which an edit does not bring forward.
    backoff: HashMap<RoomKey, (u32, Instant)>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

/// Schedules the materialization of a document `delay` from now. A later
/// call postpones it (debounce), never past [`MAX_WAIT`] after the first.
pub fn schedule(key: &RoomKey, decl: &Arc<CollabStoreDecl>, delay: Duration) {
    let now = Instant::now();
    let start = {
        let mut state = state().lock();
        let until = state.backoff.get(key).map(|&(_, until)| until);
        let entry = state.pending.entry(key.clone()).or_insert_with(|| Pending {
            decl: decl.clone(),
            due: now + delay,
            first: now,
        });
        entry.decl = decl.clone();
        entry.due = (now + delay).min(entry.first + MAX_WAIT);
        if let Some(until) = until {
            entry.due = entry.due.max(until);
        }
        // Backfill schedules each document separately. While this instance
        // is busy a full scan cannot pick up any of its new work. The ticker
        // picks it up after the running group returns.
        delay.is_zero()
            && entry.due <= now
            && !state
                .running
                .contains(&(key.org_id.clone(), key.addon_id.clone()))
    };
    global().start_ticker();
    if start {
        run_due(now);
    }
}

/// Whether a materialization of the document waits.
pub fn is_pending(key: &RoomKey) -> bool {
    state().lock().pending.contains_key(key)
}

/// Starts every due materialization, one export call at a time per addon
/// instance, off the caller's thread when a runtime exists.
pub(crate) fn run_due(now: Instant) {
    for (instance, docs) in take(|_, p| p.due <= now) {
        run_blocking(move || {
            run_group(&instance, docs);
        });
    }
}

/// Runs the pending materializations now, on this thread (shutdown): each
/// document at most once, and none the addon refused until a later retry
/// time. What stays pending keeps its durable mark and runs after the next
/// start. Returns how many documents were handed to their addons.
pub fn run_all_now() -> usize {
    let mut total = 0;
    let mut attempted: HashSet<RoomKey> = HashSet::new();
    // A group still running on another thread keeps its documents; they
    // are picked up once it finished.
    for _ in 0..250 {
        let now = Instant::now();
        let waiting: HashSet<RoomKey> = state()
            .lock()
            .backoff
            .iter()
            .filter(|(_, &(_, until))| until > now)
            .map(|(key, _)| key.clone())
            .collect();
        let groups = take(|key, _| !attempted.contains(key) && !waiting.contains(key));
        attempted.extend(
            groups
                .iter()
                .flat_map(|(_, docs)| docs.iter().map(|(k, _)| k.clone())),
        );
        if groups.is_empty() {
            if state().lock().running.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        for (instance, docs) in groups {
            total += run_group(&instance, docs);
        }
        if state().lock().pending.is_empty() {
            break;
        }
    }
    total
}

/// Documents waiting for one addon instance, with their store declaration.
type Docs = Vec<(RoomKey, Arc<CollabStoreDecl>)>;
type Group = ((String, String), Docs);

/// Removes the pending documents `pick` selects, grouped per addon
/// instance that has no call running, and marks those instances running.
fn take(pick: impl Fn(&RoomKey, &Pending) -> bool) -> Vec<Group> {
    let mut state = state().lock();
    let keys: Vec<RoomKey> = state
        .pending
        .iter()
        .filter(|(k, p)| {
            pick(k, p)
                && !state
                    .running
                    .contains(&(k.org_id.clone(), k.addon_id.clone()))
        })
        .map(|(k, _)| k.clone())
        .collect();
    let mut groups: HashMap<(String, String), Docs> = HashMap::new();
    for key in keys {
        if let Some(pending) = state.pending.remove(&key) {
            groups
                .entry((key.org_id.clone(), key.addon_id.clone()))
                .or_default()
                .push((key, pending.decl));
        }
    }
    for instance in groups.keys() {
        state.running.insert(instance.clone());
    }
    groups.into_iter().collect()
}

/// Materializes the documents of one addon instance and hands them over in
/// calls of at most [`DOCS_PER_CALL`] documents and [`BYTES_PER_CALL`] of
/// markdown (a larger document travels alone). Returns how many the addon
/// stored.
fn run_group(instance: &(String, String), mut docs: Docs) -> usize {
    docs.sort_by(|a, b| a.0.doc_id.cmp(&b.0.doc_id));
    let mut stored = 0;
    if let Some(exports) = hooks::exports() {
        let mut batch: Vec<Handed> = Vec::new();
        let mut bytes = 0;
        for (key, decl) in docs {
            // Read before the document: a mark raised after it stays.
            let mark = match store::pending_mark(&key) {
                Ok(mark) => mark,
                Err(e) => {
                    not_read(key, decl, &e);
                    continue;
                }
            };
            let settled = |key: &RoomKey| {
                if let Some(seq) = mark {
                    store::clear_pending_marks(
                        &key.org_id,
                        &key.addon_id,
                        [(key.doc_id.as_str(), seq)],
                    );
                }
            };
            let doc = match materialize_doc(&key, &decl) {
                Ok(Some(doc)) if doc.title.len() + doc.markdown.len() > COLLAB_NOTE_MAX_BYTES => {
                    tracing::warn!(
                        addon = %key.addon_id,
                        doc = %key.doc_id,
                        bytes = doc.title.len() + doc.markdown.len(),
                        "collab: document past the note size limit, not materialized"
                    );
                    global().mark_unindexed(&key, true);
                    settled(&key);
                    continue;
                }
                Ok(Some(doc)) => doc,
                Ok(None) => {
                    settled(&key);
                    continue;
                }
                Err(e) => {
                    not_read(key, decl, &e);
                    continue;
                }
            };
            let unchanged = state()
                .lock()
                .sent
                .get(&key)
                .is_some_and(|sent| *sent == sent_key(&doc));
            if unchanged {
                settled(&key);
                continue;
            }
            let full = batch.len() >= DOCS_PER_CALL
                || (!batch.is_empty() && bytes + doc.markdown.len() > BYTES_PER_CALL)
                || batch.first().is_some_and(|h| h.decl.name != decl.name);
            if full {
                stored += hand_over(exports.as_ref(), instance, std::mem::take(&mut batch));
                bytes = 0;
            }
            bytes += doc.markdown.len();
            batch.push(Handed {
                key,
                decl,
                doc,
                mark,
            });
        }
        if !batch.is_empty() {
            stored += hand_over(exports.as_ref(), instance, batch);
        }
    }
    state().lock().running.remove(instance);
    stored
}

/// A document whose rows could not be read. A busy or locked store (an
/// indexing writer after a start) is read again after
/// [`STORE_RETRY_DELAY`]: dropped, the edit stayed out of the view until
/// the next instance start replayed its durable mark. Anything else keeps
/// only that mark.
fn not_read(key: RoomKey, decl: Arc<CollabStoreDecl>, error: &CollabError) {
    tracing::warn!(addon = %key.addon_id, doc = %key.doc_id, error = error.kind(), "collab: document not materialized");
    if !error.is_retryable() {
        return;
    }
    let due = Instant::now() + STORE_RETRY_DELAY;
    let mut state = state().lock();
    let entry = state.pending.entry(key).or_insert_with(|| Pending {
        decl,
        due,
        first: due,
    });
    entry.due = entry.due.min(due);
}

/// A document going to the addon, with the pending mark read before it.
struct Handed {
    key: RoomKey,
    decl: Arc<CollabStoreDecl>,
    doc: CollabMaterialized,
    mark: Option<i64>,
}

/// One `on_collab_materialize` call of the addon instance `(org, addon)`,
/// run by an executor of that org only. A refused batch is scheduled again.
fn hand_over(
    exports: &dyn hooks::AddonExports,
    (org_id, addon_id): &(String, String),
    batch: Vec<Handed>,
) -> usize {
    let store = batch[0].decl.name.clone();
    let bytes: usize = batch.iter().map(|h| h.doc.markdown.len()).sum();
    let mut keys = Vec::with_capacity(batch.len());
    let mut docs = Vec::with_capacity(batch.len());
    for h in batch {
        keys.push((h.key, h.decl, sent_key(&h.doc), h.mark));
        docs.push(h.doc);
    }
    let started = Instant::now();
    match exports.materialize(addon_id, org_id, &CollabMaterializeInput { store, docs }) {
        Ok(()) => {
            tracing::debug!(
                addon = %addon_id,
                docs = keys.len(),
                bytes,
                ms = started.elapsed().as_millis() as u64,
                "collab: documents materialized"
            );
            let stored = keys.len();
            {
                let mut state = state().lock();
                if state.sent.len() + stored > SENT_CAPACITY {
                    state.sent.clear();
                }
                for (key, _, sent, _) in &keys {
                    state.backoff.remove(key);
                    state.sent.insert(key.clone(), sent.clone());
                }
            }
            store::clear_pending_marks(
                org_id,
                addon_id,
                keys.iter()
                    .filter_map(|(key, _, _, mark)| mark.map(|seq| (key.doc_id.as_str(), seq))),
            );
            for (key, _, _, _) in &keys {
                global().mark_unindexed(key, false);
            }
            stored
        }
        Err(e) => {
            let now = Instant::now();
            let mut unindexed = Vec::new();
            {
                let mut state = state().lock();
                for (key, decl, _, _) in keys {
                    let failures = state.backoff.get(&key).map_or(0, |(n, _)| *n) + 1;
                    let delay = RETRY_DELAY
                        .saturating_mul(1 << (failures - 1).min(16))
                        .min(MAX_RETRY_DELAY);
                    let retry_at = now + delay;
                    tracing::warn!(
                        addon = %addon_id,
                        doc = %key.doc_id,
                        failures,
                        retry_s = delay.as_secs(),
                        error = %e,
                        "collab: addon did not store the materialization, retrying"
                    );
                    state.backoff.insert(key.clone(), (failures, retry_at));
                    if failures >= UNINDEXED_AFTER {
                        unindexed.push(key.clone());
                    }
                    let entry = state.pending.entry(key).or_insert_with(|| Pending {
                        decl,
                        due: retry_at,
                        first: retry_at,
                    });
                    entry.due = retry_at;
                }
            }
            for key in &unindexed {
                global().mark_unindexed(key, true);
            }
            0
        }
    }
}

/// The materialization of one document, from its stored rows: the text and
/// the newest row come from one read, so the node doing the once-only work
/// is the one whose row the text includes.
/// Edits a room still holds unwritten follow with the materialization their
/// batch schedules. `None` for a document without any update row.
fn materialize_doc(
    key: &RoomKey,
    decl: &CollabStoreDecl,
) -> Result<Option<CollabMaterialized>, CollabError> {
    let loaded = store::load(key, decl)?;
    let Some(newest) = loaded.newest else {
        return Ok(None);
    };
    describe(key, &loaded.doc, &newest).map(Some)
}

fn describe(
    key: &RoomKey,
    doc: &Doc,
    newest: &store::NewestRow,
) -> Result<CollabMaterialized, CollabError> {
    let txn = doc.transact();
    let (title, body) = tentaflow_richdoc::from_ydoc(&txn).map_err(|_| CollabError::Unreadable)?;
    let markdown = tentaflow_richdoc::serialize(&body);
    Ok(CollabMaterialized {
        doc_id: key.doc_id.clone(),
        title,
        word_count: u32::try_from(tentaflow_richdoc::word_count(&body)).unwrap_or(u32::MAX),
        content_sha256: Hash32(Sha256::digest(markdown.as_bytes()).into()),
        markdown,
        state_vector: txn.state_vector().encode_v1(),
        schema: tentaflow_richdoc::schema_version(&txn).unwrap_or(0),
        materialized_ms: chrono::Utc::now().timestamp_millis(),
        authored_here: newest.authored_here(),
        edited: newest.edited(),
        edited_ms: newest.created_at,
        update_count: newest.update_count,
    })
}
