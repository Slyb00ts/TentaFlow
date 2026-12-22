// =============================================================================
// Plik: sync/ledger/fjall_store.rs
// Opis: Implementacja SyncLedgerStore oparta o Fjall i partycjonowane keyspace'y.
// =============================================================================

use super::types::{
    OperationSummary,
    decode, encode, partition_materialization_order, AddonStore, AppendResult, BaselineEpoch,
    CompactionPolicy,
    HybridLogicalTimestamp, InboxEntry, InboxStore, LedgerResult, NewSyncOperation, NodeChainEntry,
    NodeEnvironment, NodeFrontierEntry, NodeHead, NodeLogQuery, OperationId, OperationQuery,
    OutboxEntry, PartitionId, PeerId, RedactedRecord, RepairQueueEntry, SnapshotId,
    SyncLedgerError, SyncLedgerStore, SyncOperation, SyncOperationBody, SyncOperationSigner,
    SyncOperationVerifier,
    SyncSnapshot, SyncTarget,
};
use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode};
use parking_lot::Mutex;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};
use std::hash::Hash;
use std::ops::Bound;
use std::path::Path;

// Operations are content-addressed by op_id. `node_log` is the per-node chain
// axis (actor_node_id || 0x00 || node_seq.be -> op_id); `partition_index` is the
// materialization routing index (partition_id || 0x00 || op_id -> ()).
const OPERATIONS: &str = "operations";
// Per-node chain positions the local node holds ONLY as verified redacted
// placeholders (op_id -> RedactedRecord): authored + signed, body withheld
// because we are not a sync target for the resource. Keyed by op_id like
// `operations`, but never materialized and never relayed as full.
const REDACTED_LOG: &str = "redacted_log";
const NODE_LOG: &str = "node_log";
const PARTITION_INDEX: &str = "partition_index";
const NODE_HEADS: &str = "node_heads";
const OUTBOX: &str = "outbox";
const INBOX: &str = "inbox";
const NODE_FRONTIER: &str = "node_frontier";
const REPAIR_QUEUE: &str = "repair_queue";
const SNAPSHOTS: &str = "snapshots";
const META: &str = "meta";
const OPERATION_SUMMARIES: &str = "operation_summaries";
/// Bookkeeping of addon-SQL retention: per-author scan cursors, the newest
/// operation of every supersession key, and superseded operations waiting until
/// they may be compacted. Derived from `node_log` + `operations`, so a wipe only
/// restarts the scan.
const RETENTION: &str = "retention";
const RETENTION_CURSOR: u8 = b'c';
const RETENTION_ROW: u8 = b'r';
const RETENTION_UNKEYED: u8 = b'u';
const RETENTION_CANDIDATE: u8 = b'p';
const RETENTION_INBOX_CURSOR: u8 = b'i';
const RETENTION_FILE_CANDIDATE: u8 = b'f';
const META_EPOCH_KEY: &[u8] = b"baseline_epoch";
const META_ENVIRONMENT_KEY: &[u8] = b"node_environment";
const META_HLC_KEY: &[u8] = b"hlc_state";
const META_SCHEMA_KEY: &[u8] = b"schema_version";
// Durable "needs baseline reseed" marker. `open` sets it in the SAME persist as
// the schema-version stamp + wipe, so a crash after stamping v2 but before the
// runtime bumps the epoch and reseeds is recoverable: the next boot still sees
// the marker and repeats the (idempotent) reseed. The runtime clears it only
// AFTER a successful bump+reseed. Without it the on-disk v2 stamp would suppress
// the wipe on the retry boot, skipping the reseed and letting the local mint
// restart node_seq=1 under genesis epoch=0 - self-equivocation against peers.
const META_NEEDS_BASELINE_RESET_KEY: &[u8] = b"needs_baseline_reset";
const SEP: u8 = 0;

/// On-disk ledger layout version. Bump whenever the physical keyspace contract
/// changes incompatibly (e.g. per-partition chains → per-node chains). A node
/// that opens a ledger written under a different version cannot trust its
/// node_heads/node_log axis, so `open` wipes the directory and the runtime
/// reseeds from SQLite under a bumped epoch instead of silently restarting
/// node_seq from 1 (which would equivocate the local node against live peers
/// that still remember the old chain).
pub const LEDGER_SCHEMA_VERSION: u32 = 2;

pub struct FjallSyncLedgerStore {
    db: Database,
    operations: Keyspace,
    redacted_log: Keyspace,
    node_log: Keyspace,
    partition_index: Keyspace,
    node_heads: Keyspace,
    outbox: Keyspace,
    inbox: Keyspace,
    node_frontier: Keyspace,
    repair_queue: Keyspace,
    snapshots: Keyspace,
    meta: Keyspace,
    // Derived cache of per-operation routing summaries; rebuilt lazily from
    // `operations`, so no mutation path has to keep it in step.
    operation_summaries: Keyspace,
    retention: Keyspace,
    // Guards only the LOCAL node's head: a node is single-writer over its own
    // chain, so this serializes node_seq minting without blocking reads.
    append_lock: Mutex<()>,
    // Mirror of the durable `META_NEEDS_BASELINE_RESET_KEY` marker read at `open`.
    // The runtime reads it to force a baseline reset (bump epoch + reseed from
    // SQLite) so the freshly restarted node_seq chain is fenced from the
    // pre-upgrade chain peers remember. The on-disk marker - not this flag - is
    // the source of truth: it survives a crash before the reseed completes, so a
    // retry boot re-runs the (idempotent) reseed. `clear_baseline_reset_marker`
    // erases it only after a successful bump+reseed.
    needs_baseline_reset: bool,
    // In-memory mirror of `META_ENVIRONMENT_KEY` (ROADMAP Z12), read once at
    // `open_at` and kept current by `set_environment`. `current_environment()`
    // is on the hot path (per outbox entry per repair tick, per inbox
    // admission, per resolver request) - without this cache it hit Fjall +
    // CBOR decode on every one of those calls.
    environment_cache: parking_lot::RwLock<NodeEnvironment>,
    // Group commit: one thread fsyncs everything written since the last tick, so
    // the cost of the disk is paid once per interval and never on a request path.
    flusher: Option<Flusher>,
    // In-memory view of the work still owed: unacknowledged outbox entries per
    // target and unapplied inbox entries, in the order their authors wrote them. Both keyspaces keep every
    // entry forever (acknowledged/applied rows are compaction evidence), so
    // scanning them per push or per drain cost O(all operations ever seen) and
    // fed the replication lag. Every mutation of either keyspace updates the
    // index under this lock.
    pending: Mutex<PendingIndex>,
}

/// Where a pending entry stands in the chain of the node that wrote it.
#[derive(Clone)]
struct ChainPlace {
    author: String,
    node_seq: u64,
    hlc: HybridLogicalTimestamp,
}

impl ChainPlace {
    fn of(body: &SyncOperationBody) -> Self {
        Self {
            author: body.actor_node_id.clone(),
            node_seq: body.node_seq,
            hlc: body.hlc_timestamp.clone(),
        }
    }

    /// An outbox row whose operation is gone sorts before every chain, so the
    /// push path lists it at once and reaps it.
    fn orphan() -> Self {
        Self {
            author: String::new(),
            node_seq: 0,
            hlc: HybridLogicalTimestamp {
                wall_time_ms: i64::MIN,
                logical: 0,
                node_id: String::new(),
            },
        }
    }
}

/// Pending keys in the order their authors wrote them: each author's run in
/// `node_seq` order, the runs interleaved by the HLC of their next key. The
/// HLC of an addon SQL write is the wall clock of its capture, which can step
/// back, so it only decides between authors and never reorders one author's
/// chain. The order depends only on what is pending, never on when a key was
/// queued: the queue a restart rebuilds lists the same bounded batches as the
/// one the process kept, a write reopened after a wait is back before its
/// author's later writes, and nothing is shipped in key (hash) order, which
/// handed the receiver a random subset of a chain to answer with a gap.
struct ChainQueue<K> {
    runs: HashMap<String, BTreeMap<(u64, K), HybridLogicalTimestamp>>,
    /// The first key of every run as (its HLC, author), so the next key is
    /// found without visiting every author.
    heads: BTreeSet<(HybridLogicalTimestamp, String)>,
    places: HashMap<K, (String, u64)>,
}

impl<K: Clone + Eq + Hash + Ord> ChainQueue<K> {
    fn new() -> Self {
        Self {
            runs: HashMap::new(),
            heads: BTreeSet::new(),
            places: HashMap::new(),
        }
    }

    fn contains(&self, key: &K) -> bool {
        self.places.contains_key(key)
    }

    fn insert(&mut self, key: K, place: &ChainPlace) {
        if self.places.contains_key(&key) {
            return;
        }
        self.places
            .insert(key.clone(), (place.author.clone(), place.node_seq));
        let run = self.runs.entry(place.author.clone()).or_default();
        let before = run.first_key_value().map(|(_, hlc)| hlc.clone());
        run.insert((place.node_seq, key), place.hlc.clone());
        let after = run.first_key_value().map(|(_, hlc)| hlc.clone());
        self.move_head(&place.author, before, after);
    }

    fn remove(&mut self, key: &K) {
        self.take(key);
    }

    /// Removes `key` and returns the place it had.
    fn take(&mut self, key: &K) -> Option<ChainPlace> {
        let (author, node_seq) = self.places.remove(key)?;
        let run = self.runs.get_mut(&author)?;
        let before = run.first_key_value().map(|(_, hlc)| hlc.clone());
        let hlc = run.remove(&(node_seq, key.clone()))?;
        let after = run.first_key_value().map(|(_, hlc)| hlc.clone());
        if run.is_empty() {
            self.runs.remove(&author);
        }
        self.move_head(&author, before, after);
        Some(ChainPlace {
            author,
            node_seq,
            hlc,
        })
    }

    fn move_head(
        &mut self,
        author: &str,
        before: Option<HybridLogicalTimestamp>,
        after: Option<HybridLogicalTimestamp>,
    ) {
        if before == after {
            return;
        }
        if let Some(hlc) = before {
            self.heads.remove(&(hlc, author.to_string()));
        }
        if let Some(hlc) = after {
            self.heads.insert((hlc, author.to_string()));
        }
    }

    /// A merge of the runs: the heads come in order from `heads`, and a run
    /// whose head was taken competes with its next key in a small heap, so a
    /// pick costs a logarithm of the authors and of `limit`, not a pass over
    /// every author.
    fn oldest(&self, limit: usize) -> Vec<K> {
        let mut keys = Vec::with_capacity(limit.min(self.places.len()));
        let mut heads = self.heads.iter().peekable();
        let mut started: BinaryHeap<Reverse<(&HybridLogicalTimestamp, &str, &(u64, K))>> =
            BinaryHeap::new();
        while keys.len() < limit {
            let from_started = match (started.peek(), heads.peek()) {
                (None, None) => break,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (Some(Reverse((hlc, author, _))), Some((head_hlc, head_author))) => {
                    (*hlc, *author) < (head_hlc, head_author.as_str())
                }
            };
            let (author, from) = if from_started {
                let Some(Reverse((_, author, position))) = started.pop() else {
                    break;
                };
                (author, Bound::Included(position))
            } else {
                let Some((_, author)) = heads.next() else {
                    break;
                };
                (author.as_str(), Bound::Unbounded)
            };
            let Some(run) = self.runs.get(author) else {
                continue;
            };
            let mut rest = run.range((from, Bound::Unbounded));
            let Some(((_, key), _)) = rest.next() else {
                continue;
            };
            keys.push(key.clone());
            if let Some((position, hlc)) = rest.next() {
                started.push(Reverse((hlc, author, position)));
            }
        }
        keys
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.places.len()
    }
}

/// See [`FjallSyncLedgerStore::set_inbox_aside`].
pub struct InboxAside<'a> {
    ledger: &'a FjallSyncLedgerStore,
}

impl Drop for InboxAside<'_> {
    fn drop(&mut self) {
        let mut pending = self.ledger.pending.lock();
        for (_, queue) in std::mem::take(&mut pending.inbox.aside) {
            pending.inbox.activate(queue);
        }
    }
}

/// The unapplied inbox entries. Those of a store that does not answer are held
/// apart from the queue the drain lists, so however many there are, they take
/// none of its bounded window from other work. A hold is only in memory: after
/// a restart the store is simply tried again.
struct InboxQueue {
    active: ChainQueue<Vec<u8>>,
    held: HashMap<InboxStore, ChainQueue<Vec<u8>>>,
    /// The entries a running drain tried and could not apply yet, by addon
    /// store (`None` for every other operation: those depend on one another
    /// across tables), out of `active` so that its next listing looks past them.
    aside: HashMap<Option<AddonStore>, ChainQueue<Vec<u8>>>,
    /// The store of every entry in one of the queues above.
    stores: HashMap<Vec<u8>, InboxStore>,
}

impl InboxQueue {
    fn new() -> Self {
        Self {
            active: ChainQueue::new(),
            held: HashMap::new(),
            aside: HashMap::new(),
            stores: HashMap::new(),
        }
    }

    fn aside_of(store: &InboxStore) -> Option<AddonStore> {
        match store {
            InboxStore::Addon(store) => Some(store.clone()),
            InboxStore::CoreTable(_) | InboxStore::Files(_) => None,
        }
    }

    fn insert(&mut self, key: Vec<u8>, operation: &SyncOperation) {
        let place = ChainPlace::of(&operation.body);
        let store = operation.inbox_store();
        let aside = self.aside.get(&Self::aside_of(&store));
        if aside.is_some_and(|q| q.contains(&key)) {
            return;
        }
        self.held
            .get_mut(&store)
            .unwrap_or(&mut self.active)
            .insert(key.clone(), &place);
        self.stores.insert(key, store);
    }

    fn remove(&mut self, key: &Vec<u8>) {
        if let Some(store) = self.stores.remove(key) {
            let aside = self.aside.get_mut(&Self::aside_of(&store));
            let held = self.held.get_mut(&store);
            for queue in aside.into_iter().chain(held) {
                queue.remove(key);
            }
        }
        self.active.remove(key);
    }

    fn set_aside(&mut self, key: &Vec<u8>) {
        let Some(store) = self.stores.get(key) else {
            return;
        };
        if let Some(place) = self.active.take(key) {
            self.aside
                .entry(Self::aside_of(store))
                .or_insert_with(ChainQueue::new)
                .insert(key.clone(), &place);
        }
    }

    fn return_aside(&mut self, store: &Option<AddonStore>) {
        if let Some(queue) = self.aside.remove(store) {
            self.activate(queue);
        }
    }

    fn activate(&mut self, mut queue: ChainQueue<Vec<u8>>) {
        for key in queue.oldest(usize::MAX) {
            if let Some(place) = queue.take(&key) {
                self.active.insert(key, &place);
            }
        }
    }

    /// Returns whether `store` was not held yet. Visits every pending entry,
    /// once when an outage starts and never while entries are picked.
    fn hold(&mut self, store: &InboxStore) -> bool {
        if self.held.contains_key(store) {
            return false;
        }
        let mut queue = ChainQueue::new();
        let mut aside = self.aside.get_mut(&Self::aside_of(store));
        for (key, _) in self.stores.iter().filter(|(_, of)| *of == store) {
            let set_aside = aside.as_mut().and_then(|aside| aside.take(key));
            if let Some(place) = set_aside.or_else(|| self.active.take(key)) {
                queue.insert(key.clone(), &place);
            }
        }
        self.held.insert(store.clone(), queue);
        true
    }

    /// Every core table with entries waiting that is not held.
    fn answering_core_tables(&self) -> Vec<InboxStore> {
        let tables: HashSet<&InboxStore> = self
            .stores
            .values()
            .filter(|store| matches!(store, InboxStore::CoreTable(_)))
            .collect();
        tables
            .into_iter()
            .filter(|table| !self.held.contains_key(table))
            .cloned()
            .collect()
    }

    /// Returns whether `store` was held.
    fn release(&mut self, store: &InboxStore) -> bool {
        let Some(queue) = self.held.remove(store) else {
            return false;
        };
        self.activate(queue);
        true
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        let apart = self.held.values().chain(self.aside.values());
        self.active.len() + apart.map(ChainQueue::len).sum::<usize>()
    }
}

struct PendingIndex {
    outbox: HashMap<String, ChainQueue<OperationId>>,
    /// Every target that ever held an outbox row. An operation's rows are found by
    /// probing these few keys instead of scanning the whole outbox.
    outbox_targets: HashSet<String>,
    inbox: InboxQueue,
    /// Inbox entries parked as `ordering_exhausted`, waiting to be reopened.
    exhausted: HashSet<Vec<u8>>,
    /// Every peer that ever delivered an inbox row, so the rows of one operation
    /// are found by probing these keys.
    inbox_sources: HashSet<String>,
    /// Inbox entries parked as `schema_pending`, per addon, waiting for that
    /// addon's migrations to change.
    schema_waiting: HashMap<String, SchemaWaiting>,
}

/// The parked writes of one addon, also indexed by author so a later write of
/// the same author can wait behind them instead of overtaking them.
#[derive(Default)]
struct SchemaWaiting {
    keys: HashMap<Vec<u8>, (String, u64)>,
    by_author: HashMap<String, BTreeSet<u64>>,
}

impl SchemaWaiting {
    fn insert(&mut self, key: &[u8], author: &str, node_seq: u64) {
        if self
            .keys
            .insert(key.to_vec(), (author.to_string(), node_seq))
            .is_none()
        {
            self.by_author
                .entry(author.to_string())
                .or_default()
                .insert(node_seq);
        }
    }

    fn remove(&mut self, key: &[u8]) {
        let Some((author, node_seq)) = self.keys.remove(key) else {
            return;
        };
        if let Some(seqs) = self.by_author.get_mut(&author) {
            seqs.remove(&node_seq);
            if seqs.is_empty() {
                self.by_author.remove(&author);
            }
        }
    }

    fn len(&self) -> usize {
        self.keys.len()
    }
}

impl PendingIndex {
    fn new() -> Self {
        Self {
            outbox: HashMap::new(),
            outbox_targets: HashSet::new(),
            inbox: InboxQueue::new(),
            exhausted: HashSet::new(),
            inbox_sources: HashSet::new(),
            schema_waiting: HashMap::new(),
        }
    }

    /// The chain place `entry` needs to join its target's queue, `None` when
    /// it is acknowledged or already queued. Read BEFORE the row is written:
    /// a place that cannot be read fails the write, instead of leaving a
    /// durable pending row the index never lists.
    fn outbox_place(
        &self,
        entry: &OutboxEntry,
        operations: &Keyspace,
    ) -> LedgerResult<Option<ChainPlace>> {
        let queued = self
            .outbox
            .get(entry.target.as_str())
            .is_some_and(|queue| queue.contains(&entry.op_id));
        if entry.acknowledged || queued {
            return Ok(None);
        }
        operation_place(operations, entry.op_id).map(Some)
    }

    /// `place` comes from [`Self::outbox_place`], under the same lock.
    fn track_outbox(&mut self, entry: &OutboxEntry, place: Option<ChainPlace>) {
        if !self.outbox_targets.contains(entry.target.as_str()) {
            self.outbox_targets.insert(entry.target.as_str().to_string());
        }
        if entry.acknowledged {
            if let Some(queue) = self.outbox.get_mut(entry.target.as_str()) {
                queue.remove(&entry.op_id);
            }
            return;
        }
        if let Some(place) = place {
            self.outbox
                .entry(entry.target.as_str().to_string())
                .or_insert_with(ChainQueue::new)
                .insert(entry.op_id, &place);
        }
    }

    fn track_inbox(&mut self, key: &[u8], entry: &InboxEntry) {
        if !self.inbox_sources.contains(entry.source.as_str()) {
            self.inbox_sources.insert(entry.source.as_str().to_string());
        }
        let waiting_for_schema = entry.schema_pending && !entry.applied && !entry.conflicted;
        if entry.applied || entry.conflicted || waiting_for_schema {
            self.inbox.remove(&key.to_vec());
        } else {
            self.inbox.insert(key.to_vec(), &entry.operation);
        }
        if !entry.applied && entry.ordering_exhausted {
            self.exhausted.insert(key.to_vec());
        } else {
            self.exhausted.remove(key);
        }
        let body = &entry.operation.body;
        if waiting_for_schema {
            self.schema_waiting
                .entry(body.addon_id.clone())
                .or_default()
                .insert(key, &body.actor_node_id, body.node_seq);
        } else {
            self.stop_waiting(key, &body.addon_id);
        }
    }

    fn stop_waiting(&mut self, key: &[u8], addon_id: &str) {
        if let Some(waiting) = self.schema_waiting.get_mut(addon_id) {
            waiting.remove(key);
            if waiting.len() == 0 {
                self.schema_waiting.remove(addon_id);
            }
        }
    }

    fn untrack_inbox(&mut self, key: &[u8], addon_id: &str) {
        self.inbox.remove(&key.to_vec());
        self.exhausted.remove(key);
        self.stop_waiting(key, addon_id);
    }

    /// Rebuilds the whole view from the keyspaces (open, and after a bulk reset).
    fn scan(outbox: &Keyspace, inbox: &Keyspace, operations: &Keyspace) -> LedgerResult<Self> {
        let mut index = Self::new();
        for item in outbox.iter() {
            let (_, value) = item.into_inner()?;
            let entry = decode::<OutboxEntry>(value.as_ref())?;
            let place = index.outbox_place(&entry, operations)?;
            index.track_outbox(&entry, place);
        }
        for item in inbox.iter() {
            let (key, value) = item.into_inner()?;
            index.track_inbox(key.as_ref(), &decode::<InboxEntry>(value.as_ref())?);
        }
        Ok(index)
    }
}

/// The chain place of an operation, read when its outbox row is queued.
fn operation_place(operations: &Keyspace, op_id: OperationId) -> LedgerResult<ChainPlace> {
    Ok(match operations.get(op_id.as_bytes())? {
        Some(operation) => ChainPlace::of(&decode::<SyncOperation>(operation.as_ref())?.body),
        None => ChainPlace::orphan(),
    })
}

/// Reopen budget of an ordering-exhausted inbox entry.
const MAX_ORDERING_REOPEN_CYCLES: u8 = 3;

const FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

struct Flusher {
    stop: std::sync::mpsc::Sender<()>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Flusher {
    fn spawn(db: Database) -> Self {
        let (stop, rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name("ledger-fsync".into())
            .spawn(move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    rx.recv_timeout(FLUSH_INTERVAL)
                {
                    if let Err(e) = db.persist(PersistMode::SyncAll) {
                        tracing::warn!("sync ledger: background fsync failed: {e}");
                    }
                }
                if let Err(e) = db.persist(PersistMode::SyncAll) {
                    tracing::warn!("sync ledger: final fsync failed: {e}");
                }
            })
            .expect("spawn ledger fsync thread");
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for FjallSyncLedgerStore {
    fn drop(&mut self) {
        if let Some(mut flusher) = self.flusher.take() {
            let _ = flusher.stop.send(());
            if let Some(handle) = flusher.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

impl FjallSyncLedgerStore {
    /// Picks the frontier entry to persist for `candidate` without ever regressing.
    /// The redacted->full upgrade path admits a body at a position BELOW the current
    /// frontier (we caught up past it holding only a placeholder), so it passes a
    /// frontier carrying that lower `last_seq`. Writing it verbatim would rewind the
    /// node frontier and make us re-pull (and possibly re-admit as a fork) every seq
    /// between the upgraded position and the real head. Keep the higher head and its
    /// hash; only adopt the candidate when it genuinely advances the chain.
    fn frontier_to_persist(&self, candidate: NodeFrontierEntry) -> LedgerResult<NodeFrontierEntry> {
        match self.get_node_frontier(&candidate.node_id)? {
            Some(existing) if existing.last_seq >= candidate.last_seq => Ok(existing),
            _ => Ok(candidate),
        }
    }

    pub fn open(path: impl AsRef<Path>) -> LedgerResult<Self> {
        let path = path.as_ref();
        let mut store = Self::open_at(path)?;

        // Schema fence: an on-disk layout written by a different build cannot be
        // trusted, because the per-node chain axis (node_heads/node_log) may have
        // a different meaning. Detect a missing/mismatched version, wipe the whole
        // directory, and re-open fresh so the local node never reuses stale heads.
        let on_disk = match store.meta.get(META_SCHEMA_KEY)? {
            Some(value) => Some(decode::<u32>(value.as_ref())?),
            None => None,
        };
        match on_disk {
            Some(version) if version == LEDGER_SCHEMA_VERSION => {
                // Current schema, but a prior boot may have wiped + stamped v2 and
                // then crashed before the runtime finished the reseed. The durable
                // marker tells us the reseed still owes us; pick it up so the
                // runtime repeats it instead of minting under genesis epoch=0.
                store.needs_baseline_reset = match store.meta.get(META_NEEDS_BASELINE_RESET_KEY)? {
                    Some(value) => decode::<bool>(value.as_ref())?,
                    None => false,
                };
            }
            Some(version) => {
                // Drop the open handle before removing files so no keyspace holds
                // the directory, then rebuild from scratch.
                drop(store);
                wipe_ledger_dir(path)?;
                store = Self::open_at(path)?;
                // Stamp the version AND the durable reseed marker in one persist:
                // the marker must survive a crash before the runtime reseeds.
                store
                    .meta
                    .insert(META_SCHEMA_KEY, encode(&LEDGER_SCHEMA_VERSION)?)?;
                store
                    .meta
                    .insert(META_NEEDS_BASELINE_RESET_KEY, encode(&true)?)?;
                store.persist_durable()?;
                store.needs_baseline_reset = true;
                tracing::warn!(
                    "sync ledger: on-disk schema v{version} != v{LEDGER_SCHEMA_VERSION}, \
                     wiped ledger and forcing baseline reseed under a bumped epoch"
                );
            }
            None if store_is_empty(&store)? => {
                // Brand-new ledger: stamp the current version, nothing to migrate.
                store
                    .meta
                    .insert(META_SCHEMA_KEY, encode(&LEDGER_SCHEMA_VERSION)?)?;
                store.persist_durable()?;
            }
            None => {
                // Populated but unversioned: predates the schema fence, so its
                // layout is the pre-v2 per-partition chain. Wipe and reseed.
                drop(store);
                wipe_ledger_dir(path)?;
                store = Self::open_at(path)?;
                store
                    .meta
                    .insert(META_SCHEMA_KEY, encode(&LEDGER_SCHEMA_VERSION)?)?;
                store
                    .meta
                    .insert(META_NEEDS_BASELINE_RESET_KEY, encode(&true)?)?;
                store.persist_durable()?;
                store.needs_baseline_reset = true;
                tracing::warn!(
                    "sync ledger: unversioned on-disk schema, wiped ledger and forcing \
                     baseline reseed under a bumped epoch"
                );
            }
        }
        // Only a ledger that survived the schema fence has rows this build can
        // decode, so the index is built here and not in `open_at`.
        store.rebuild_pending_index(&mut store.pending.lock())?;
        Ok(store)
    }

    fn rebuild_pending_index(&self, pending: &mut PendingIndex) -> LedgerResult<()> {
        *pending = PendingIndex::scan(&self.outbox, &self.inbox, &self.operations)?;
        Ok(())
    }

    /// Puts other bytes in the place of an inbox row and answers with the ones
    /// that were there. A row no reader can decode fails the listing that
    /// reaches it.
    #[cfg(test)]
    pub(crate) fn replace_inbox_row(
        &self,
        source: &PeerId,
        op_id: OperationId,
        row: &[u8],
    ) -> Vec<u8> {
        let key = inbox_key(source, op_id);
        let previous = self.inbox.get(&key).expect("inbox row").expect("inbox row");
        self.inbox.insert(&key, row).expect("inbox row");
        previous.to_vec()
    }

    /// The rows of keys picked from the index.
    fn unapplied_inbox_entries(&self, candidates: Vec<Vec<u8>>) -> LedgerResult<Vec<InboxEntry>> {
        let unapplied_row = |key: &[u8]| -> LedgerResult<Option<InboxEntry>> {
            let Some(value) = self.inbox.get(key)? else {
                return Ok(None);
            };
            let entry = decode::<InboxEntry>(value.as_ref())?;
            Ok((!(entry.applied || entry.conflicted || entry.schema_pending)).then_some(entry))
        };
        let mut entries = Vec::with_capacity(candidates.len());
        let mut stale = Vec::new();
        for key in candidates {
            match unapplied_row(&key)? {
                Some(entry) => entries.push(entry),
                None => stale.push(key),
            }
        }
        // Read again under the lock, as in `list_pending_outbox`: a redelivery
        // since the read above made the row pending again.
        if !stale.is_empty() {
            let mut pending = self.pending.lock();
            for key in stale {
                if unapplied_row(&key)?.is_none() {
                    pending.inbox.remove(&key);
                }
            }
        }
        Ok(entries)
    }

    /// Read-modify-write of one inbox row. The index lock spans the whole cycle so
    /// two writers cannot leave the index disagreeing with the row they wrote.
    fn modify_inbox_entry<R>(
        &self,
        source: &PeerId,
        op_id: OperationId,
        change: impl FnOnce(&mut InboxEntry) -> R,
    ) -> LedgerResult<R> {
        let mut pending = self.pending.lock();
        let mut entry = load_inbox_entry(&self.inbox, source, op_id)?;
        let result = change(&mut entry);
        let key = inbox_key(source, op_id);
        self.inbox.insert(&key, encode(&entry)?)?;
        pending.track_inbox(&key, &entry);
        drop(pending);
        self.persist()?;
        Ok(result)
    }

    fn modify_outbox_entry(
        &self,
        target: &SyncTarget,
        op_id: OperationId,
        change: impl FnOnce(&mut OutboxEntry),
    ) -> LedgerResult<()> {
        let mut pending = self.pending.lock();
        let mut entry = load_outbox_entry(&self.outbox, target, op_id)?;
        change(&mut entry);
        let place = pending.outbox_place(&entry, &self.operations)?;
        self.outbox.insert(outbox_key(target, op_id), encode(&entry)?)?;
        pending.track_outbox(&entry, place);
        drop(pending);
        self.persist()
    }

    fn open_at(path: &Path) -> LedgerResult<Self> {
        let db = Database::builder(path).open()?;
        let db_for_flusher = db.clone();
        let meta = db.keyspace(META, KeyspaceCreateOptions::default)?;
        let environment = match meta.get(META_ENVIRONMENT_KEY)? {
            Some(value) => decode(value.as_ref())?,
            None => NodeEnvironment::default(),
        };
        Ok(Self {
            operation_summaries: db.keyspace(OPERATION_SUMMARIES, KeyspaceCreateOptions::default)?,
            retention: db.keyspace(RETENTION, KeyspaceCreateOptions::default)?,
            operations: db.keyspace(OPERATIONS, KeyspaceCreateOptions::default)?,
            redacted_log: db.keyspace(REDACTED_LOG, KeyspaceCreateOptions::default)?,
            node_log: db.keyspace(NODE_LOG, KeyspaceCreateOptions::default)?,
            partition_index: db.keyspace(PARTITION_INDEX, KeyspaceCreateOptions::default)?,
            node_heads: db.keyspace(NODE_HEADS, KeyspaceCreateOptions::default)?,
            outbox: db.keyspace(OUTBOX, KeyspaceCreateOptions::default)?,
            inbox: db.keyspace(INBOX, KeyspaceCreateOptions::default)?,
            node_frontier: db.keyspace(NODE_FRONTIER, KeyspaceCreateOptions::default)?,
            repair_queue: db.keyspace(REPAIR_QUEUE, KeyspaceCreateOptions::default)?,
            snapshots: db.keyspace(SNAPSHOTS, KeyspaceCreateOptions::default)?,
            meta,
            db,
            append_lock: Mutex::new(()),
            needs_baseline_reset: false,
            environment_cache: parking_lot::RwLock::new(environment),
            flusher: Some(Flusher::spawn(db_for_flusher)),
            pending: Mutex::new(PendingIndex::new()),
        })
    }

    /// True if a durable baseline-reset marker is set (stale-schema wipe, possibly
    /// from a prior boot that crashed mid-reseed); the runtime then forces a
    /// baseline reseed under a bumped epoch and clears the marker on success.
    pub fn needs_baseline_reset(&self) -> bool {
        self.needs_baseline_reset
    }

    /// Erases the durable baseline-reset marker. The runtime calls this ONLY after
    /// a successful bump+reseed, so a crash anywhere before this point leaves the
    /// marker in place and the next boot repeats the idempotent reseed.
    pub fn clear_baseline_reset_marker(&self) -> LedgerResult<()> {
        self.meta.remove(META_NEEDS_BASELINE_RESET_KEY)?;
        self.persist_durable()
    }

    /// Hot-path persist: hands the journal to the OS (survives a process crash)
    /// without waiting for the disk. A full fsync per mutation parked the async
    /// workers for tens of milliseconds to seconds on a busy or slow disk; the
    /// background flusher bounds the power-loss window instead.
    fn persist(&self) -> LedgerResult<()> {
        Ok(self.db.persist(PersistMode::Buffer)?)
    }

    /// Full fsync for the rare markers that must outlive a power cut (schema
    /// stamp, baseline-reset marker).
    fn persist_durable(&self) -> LedgerResult<()> {
        Ok(self.db.persist(PersistMode::SyncAll)?)
    }

    fn load_node_head(&self, node_id: &str) -> LedgerResult<Option<NodeHead>> {
        match self.node_heads.get(node_id.as_bytes())? {
            Some(value) => Ok(Some(decode(value.as_ref())?)),
            None => Ok(None),
        }
    }

    /// Parks an inbox entry until its addon's schema changes: it leaves the
    /// drain queue and waits in `schema_waiting`. Returns how many entries of
    /// the same addon wait now, this one included.
    pub fn mark_inbox_schema_pending(
        &self,
        source: &PeerId,
        op_id: OperationId,
        message: String,
    ) -> LedgerResult<usize> {
        let mut pending = self.pending.lock();
        let mut entry = load_inbox_entry(&self.inbox, source, op_id)?;
        entry.schema_pending = true;
        entry.conflicted = false;
        entry.deferred_count = 0;
        entry.conflict_message = Some(message);
        let key = inbox_key(source, op_id);
        self.inbox.insert(&key, encode(&entry)?)?;
        pending.track_inbox(&key, &entry);
        let waiting = pending
            .schema_waiting
            .get(&entry.operation.body.addon_id)
            .map_or(0, SchemaWaiting::len);
        drop(pending);
        self.persist()?;
        Ok(waiting)
    }

    /// Takes the pending operations of a store that does not answer out of
    /// [`SyncLedgerStore::list_unapplied_inbox`], those that arrive later
    /// included, until [`Self::release_store`]. Returns whether it was not held
    /// yet.
    pub fn hold_store(&self, store: &InboxStore) -> bool {
        self.pending.lock().inbox.hold(store)
    }

    /// [`Self::hold_store`] for every core table with operations waiting: they
    /// share one database, so a lock it does not grant to one it grants to none.
    /// Returns whether any was not held yet.
    pub fn hold_core_tables(&self) -> bool {
        let inbox = &mut self.pending.lock().inbox;
        let tables = inbox.answering_core_tables();
        for table in &tables {
            inbox.hold(table);
        }
        !tables.is_empty()
    }

    /// Puts the operations of a held store back in the drain queue, each at its
    /// place in its author's chain. Returns whether the store was held.
    pub fn release_store(&self, store: &InboxStore) -> bool {
        self.pending.lock().inbox.release(store)
    }

    pub fn store_held(&self, store: &InboxStore) -> bool {
        self.pending.lock().inbox.held.contains_key(store)
    }

    /// The held stores that have operations waiting.
    pub fn held_stores(&self) -> HashSet<InboxStore> {
        let pending = self.pending.lock();
        let waiting = pending
            .inbox
            .held
            .iter()
            .filter(|(_, queue)| !queue.places.is_empty());
        waiting.map(|(store, _)| store.clone()).collect()
    }

    /// The oldest waiting operation of each of `stores` that is held: the one to
    /// find out with whether the store answers again.
    pub fn oldest_held_writes(
        &self,
        stores: &HashSet<InboxStore>,
    ) -> LedgerResult<Vec<InboxEntry>> {
        let candidates: Vec<Vec<u8>> = {
            let pending = self.pending.lock();
            let held = stores.iter().filter_map(|s| pending.inbox.held.get(s));
            held.flat_map(|queue| queue.oldest(1)).collect()
        };
        self.unapplied_inbox_entries(candidates)
    }

    /// Takes entries a drain tried without applying them out of
    /// [`SyncLedgerStore::list_unapplied_inbox`], so its bounded listing
    /// reaches what lies behind them. They come back with
    /// [`Self::return_inbox_aside`], and all of them when `InboxAside` is
    /// dropped.
    pub fn set_inbox_aside(&self, entries: &[(PeerId, OperationId)]) {
        let mut pending = self.pending.lock();
        for (source, op_id) in entries {
            pending.inbox.set_aside(&inbox_key(source, *op_id));
        }
    }

    /// Lists the entries set aside for `store` again (`None`: those that are
    /// no addon SQL write).
    pub fn return_inbox_aside(&self, store: &Option<AddonStore>) {
        self.pending.lock().inbox.return_aside(store);
    }

    /// Ends the set-aside of a drain when dropped, however the drain ends.
    pub fn inbox_aside(&self) -> InboxAside<'_> {
        InboxAside { ledger: self }
    }

    /// How many inbox entries of `addon_id` wait for its schema.
    pub fn schema_pending_count(&self, addon_id: &str) -> usize {
        self.pending
            .lock()
            .schema_waiting
            .get(addon_id)
            .map_or(0, SchemaWaiting::len)
    }

    /// Whether an earlier write of `author` to `addon_id` waits for the schema.
    /// A later write of the same author must then wait too: applying it first
    /// would replay that author's writes out of order.
    pub fn schema_pending_precedes(&self, addon_id: &str, author: &str, node_seq: u64) -> bool {
        self.pending
            .lock()
            .schema_waiting
            .get(addon_id)
            .and_then(|waiting| waiting.by_author.get(author))
            .and_then(|seqs| seqs.first())
            .is_some_and(|first| *first < node_seq)
    }

    /// Returns the entries waiting for the schema of `addon_id` (every addon
    /// when `None`) to the drain queue. Returns how many were reopened.
    pub fn reopen_schema_pending(&self, addon_id: Option<&str>) -> LedgerResult<usize> {
        let mut pending = self.pending.lock();
        let keys: Vec<Vec<u8>> = match addon_id {
            Some(addon_id) => pending
                .schema_waiting
                .get(addon_id)
                .map(|waiting| waiting.keys.keys().cloned().collect())
                .unwrap_or_default(),
            None => pending
                .schema_waiting
                .values()
                .flat_map(|waiting| waiting.keys.keys().cloned())
                .collect(),
        };
        let mut parked = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(value) = self.inbox.get(&key)? else {
                if let Some(addon_id) = addon_id {
                    pending.stop_waiting(&key, addon_id);
                }
                continue;
            };
            let entry: InboxEntry = decode(value.as_ref())?;
            if !entry.schema_pending {
                pending.track_inbox(&key, &entry);
                continue;
            }
            parked.push((key, entry));
        }
        let mut reopened = 0usize;
        for (key, mut entry) in parked {
            entry.schema_pending = false;
            entry.conflict_message = None;
            self.inbox.insert(&key, encode(&entry)?)?;
            pending.track_inbox(&key, &entry);
            reopened += 1;
        }
        drop(pending);
        if reopened > 0 {
            self.persist()?;
        }
        Ok(reopened)
    }

    /// One page of inbox rows in key order, strictly after `after`. Retention
    /// walks the inbox in pages so a run does bounded work.
    pub fn inbox_page(
        &self,
        after: Option<&[u8]>,
        limit: usize,
    ) -> LedgerResult<Vec<(Vec<u8>, InboxEntry)>> {
        let iter = match after {
            Some(after) => self
                .inbox
                .range::<Vec<u8>, _>((Bound::Excluded(after.to_vec()), Bound::Unbounded)),
            None => self.inbox.iter(),
        };
        let mut page = Vec::new();
        for item in iter.take(limit) {
            let (key, value) = item.into_inner()?;
            page.push((key.to_vec(), decode::<InboxEntry>(value.as_ref())?));
        }
        Ok(page)
    }

    /// Hands the retention pass's writes to the OS in one go. The retention
    /// setters and the inbox removals it makes do not persist one by one:
    /// losing them to a crash only repeats work (an applied entry is never
    /// drained again, its marker or not).
    pub fn persist_retention(&self) -> LedgerResult<()> {
        self.persist()
    }

    /// Records when an entry settled, for entries settled before
    /// `settled_at_ms` existed; an entry already stamped keeps its time.
    pub fn stamp_inbox_settled(&self, key: &[u8], at_ms: i64) -> LedgerResult<()> {
        // Held across the read-modify-write, as every inbox writer does.
        let _pending = self.pending.lock();
        let Some(value) = self.inbox.get(key)? else {
            return Ok(());
        };
        let mut entry: InboxEntry = decode(value.as_ref())?;
        if entry.settled_at_ms != 0 {
            return Ok(());
        }
        entry.settled_at_ms = at_ms;
        self.inbox.insert(key, encode(&entry)?)?;
        Ok(())
    }

    /// Removes one inbox row. Only for a settled entry: re-delivery of its
    /// operation is answered from the author's chain frontier (`node_seq` below
    /// the frontier is `AlreadyKnown`) and never reaches the inbox again.
    /// Persisted by `persist_retention`.
    pub fn remove_inbox_entry(&self, key: &[u8]) -> LedgerResult<()> {
        let mut pending = self.pending.lock();
        let Some(value) = self.inbox.get(key)? else {
            return Ok(());
        };
        let entry: InboxEntry = decode(value.as_ref())?;
        self.inbox.remove(key)?;
        pending.untrack_inbox(key, &entry.operation.body.addon_id);
        Ok(())
    }

    /// Every inbox row of `op_id` (one per peer that delivered it).
    pub fn inbox_entries_for_operation(&self, op_id: OperationId) -> LedgerResult<Vec<InboxEntry>> {
        let sources: Vec<String> = self.pending.lock().inbox_sources.iter().cloned().collect();
        let mut entries = Vec::new();
        for source in sources {
            let source = PeerId::new(source)?;
            if let Some(value) = self.inbox.get(inbox_key(&source, op_id))? {
                entries.push(decode(value.as_ref())?);
            }
        }
        Ok(entries)
    }

    /// Whether the ledger holds `op_id`, in full or compacted to its chain
    /// position.
    pub fn holds_operation(&self, op_id: OperationId) -> LedgerResult<bool> {
        Ok(self.operations.get(op_id.as_bytes())?.is_some()
            || self.redacted_log.get(op_id.as_bytes())?.is_some())
    }

    /// Whether any snapshot is stored. A snapshot restore re-applies every
    /// operation it carries and relies on the applied markers to skip those
    /// already applied, so markers are kept while one exists.
    pub fn has_snapshots(&self) -> LedgerResult<bool> {
        Ok(self.snapshots.iter().next().is_some())
    }

    /// Node ids whose chain this node observed (every foreign author).
    pub fn frontier_node_ids(&self) -> LedgerResult<Vec<String>> {
        let mut ids = Vec::new();
        for item in self.node_frontier.iter() {
            let key = item.key()?;
            ids.push(String::from_utf8_lossy(key.as_ref()).into_owned());
        }
        Ok(ids)
    }

    /// Replaces an operation's body with its signed chain placeholder: the
    /// content row, its partition index entry, its routing summary and its
    /// (acknowledged) outbox rows go; `node_log` and a `redacted_log` row keep
    /// the position, so the author's chain stays dense for every requester and
    /// equivocation at this position is still detected.
    pub fn compact_operation(&self, operation: &SyncOperation) -> LedgerResult<()> {
        let op_id = operation.op_id;
        let record = RedactedRecord {
            op_id,
            operation_hash: operation.operation_hash,
            actor_node_id: operation.body.actor_node_id.clone(),
            node_seq: operation.body.node_seq,
            prev_node_hash: operation.body.prev_node_hash,
            signature: operation.signature.clone(),
        };
        let mut pending = self.pending.lock();
        let targets: Vec<String> = pending.outbox_targets.iter().cloned().collect();
        let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));
        batch.insert(
            &self.redacted_log,
            op_id.as_bytes().to_vec(),
            encode(&record)?,
        );
        batch.remove(&self.operations, op_id.as_bytes().to_vec());
        batch.remove(
            &self.partition_index,
            partition_index_key(&operation.body.partition_id, op_id),
        );
        batch.remove(&self.operation_summaries, op_id.as_bytes().to_vec());
        for target in &targets {
            let target = SyncTarget::new(target.clone())?;
            batch.remove(&self.outbox, outbox_key(&target, op_id));
        }
        batch.commit()?;
        for target in &targets {
            if let Some(queue) = pending.outbox.get_mut(target.as_str()) {
                queue.remove(&op_id);
            }
        }
        drop(pending);
        self.persist()
    }

    /// Up to `limit` positions of `node_id`'s chain from `from_seq` on, as
    /// `(node_seq, op_id)`, read by key range (no scan of the earlier chain).
    pub fn node_log_page(
        &self,
        node_id: &str,
        from_seq: u64,
        limit: usize,
    ) -> LedgerResult<Vec<(u64, OperationId)>> {
        let start = node_log_key(node_id, from_seq);
        let end = node_log_key(node_id, u64::MAX);
        let mut page = Vec::new();
        for item in self.node_log.range(start..=end).take(limit) {
            let (key, value) = item.into_inner()?;
            let Some(node_seq) = node_seq_from_node_log_key(key.as_ref()) else {
                continue;
            };
            page.push((node_seq, operation_id_from_bytes(value.as_ref())?));
        }
        Ok(page)
    }

    /// Where the retention pass stopped in the inbox (`None` = start over).
    pub fn retention_inbox_cursor(&self) -> LedgerResult<Option<Vec<u8>>> {
        Ok(self
            .retention
            .get(retention_key(RETENTION_INBOX_CURSOR, &[]))?
            .map(|value| value.to_vec()))
    }

    pub fn set_retention_inbox_cursor(&self, cursor: Option<&[u8]>) -> LedgerResult<()> {
        match cursor {
            Some(cursor) => self
                .retention
                .insert(retention_key(RETENTION_INBOX_CURSOR, &[]), cursor.to_vec())?,
            None => self
                .retention
                .remove(retention_key(RETENTION_INBOX_CURSOR, &[]))?,
        }
        Ok(())
    }

    /// Last `node_seq` of `author`'s chain the retention scan has processed.
    pub fn retention_cursor(&self, author: &str) -> LedgerResult<u64> {
        match self
            .retention
            .get(retention_key(RETENTION_CURSOR, author.as_bytes()))?
        {
            Some(value) => decode(value.as_ref()),
            None => Ok(0),
        }
    }

    pub fn set_retention_cursor(&self, author: &str, node_seq: u64) -> LedgerResult<()> {
        self.retention.insert(
            retention_key(RETENTION_CURSOR, author.as_bytes()),
            encode(&node_seq)?,
        )?;
        Ok(())
    }

    /// The newest keyed write of `author` to one row (`row_key`), if seen.
    pub fn retention_row(
        &self,
        author: &str,
        row_key: &[u8; 32],
    ) -> LedgerResult<Option<RetainedRow>> {
        match self
            .retention
            .get(retention_author_key(RETENTION_ROW, author, row_key))?
        {
            Some(value) => Ok(Some(decode(value.as_ref())?)),
            None => Ok(None),
        }
    }

    pub fn set_retention_row(
        &self,
        author: &str,
        row_key: &[u8; 32],
        row: &RetainedRow,
    ) -> LedgerResult<()> {
        self.retention.insert(
            retention_author_key(RETENTION_ROW, author, row_key),
            encode(row)?,
        )?;
        Ok(())
    }

    /// `node_seq` of `author`'s newest write to one table (`table_key`) whose
    /// rows cannot be told from its text; 0 when there was none.
    pub fn retention_unkeyed_seq(&self, author: &str, table_key: &[u8; 32]) -> LedgerResult<u64> {
        match self
            .retention
            .get(retention_author_key(RETENTION_UNKEYED, author, table_key))?
        {
            Some(value) => decode(value.as_ref()),
            None => Ok(0),
        }
    }

    pub fn set_retention_unkeyed_seq(
        &self,
        author: &str,
        table_key: &[u8; 32],
        node_seq: u64,
    ) -> LedgerResult<()> {
        self.retention.insert(
            retention_author_key(RETENTION_UNKEYED, author, table_key),
            encode(&node_seq)?,
        )?;
        Ok(())
    }

    /// Queues a superseded operation; it is compacted once it may be.
    pub fn add_compaction_candidate(
        &self,
        op_id: OperationId,
        superseded_by: OperationId,
    ) -> LedgerResult<()> {
        self.retention.insert(
            retention_key(RETENTION_CANDIDATE, op_id.as_bytes()),
            encode(&superseded_by)?,
        )?;
        Ok(())
    }

    /// Queued superseded operations with the operation that superseded each.
    /// Every candidate is either compacted or dropped from the queue when
    /// processed, so the oldest entries never block the rest.
    pub fn compaction_candidates(
        &self,
        limit: usize,
    ) -> LedgerResult<Vec<(OperationId, OperationId)>> {
        let mut out = Vec::new();
        for item in self
            .retention
            .prefix(retention_key(RETENTION_CANDIDATE, &[]))
            .take(limit)
        {
            let (key, value) = item.into_inner()?;
            let op_id = operation_id_from_bytes(&key[2..])?;
            out.push((op_id, decode(value.as_ref())?));
        }
        Ok(out)
    }

    pub fn remove_compaction_candidate(&self, op_id: OperationId) -> LedgerResult<()> {
        self.retention
            .remove(retention_key(RETENTION_CANDIDATE, op_id.as_bytes()))?;
        Ok(())
    }

    /// Queues a chunk or manifest of an addon file; it is compacted once its
    /// file is deleted, or settled everywhere and old enough.
    pub fn add_file_compaction_candidate(&self, op_id: OperationId) -> LedgerResult<()> {
        self.retention.insert(
            retention_key(RETENTION_FILE_CANDIDATE, op_id.as_bytes()),
            Vec::<u8>::new(),
        )?;
        Ok(())
    }

    /// Queued addon file operations, oldest key first.
    pub fn file_compaction_candidates(&self, limit: usize) -> LedgerResult<Vec<OperationId>> {
        let mut out = Vec::new();
        for item in self
            .retention
            .prefix(retention_key(RETENTION_FILE_CANDIDATE, &[]))
            .take(limit)
        {
            let key = item.key()?;
            out.push(operation_id_from_bytes(&key[2..])?);
        }
        Ok(out)
    }

    pub fn remove_file_compaction_candidate(&self, op_id: OperationId) -> LedgerResult<()> {
        self.retention
            .remove(retention_key(RETENTION_FILE_CANDIDATE, op_id.as_bytes()))?;
        Ok(())
    }

    /// Encoded bytes of the live values in the keyspaces that grow with every
    /// write (operations, chain index and placeholders, outbox, inbox). A logical size,
    /// independent of when the LSM tree reclaims deleted values on disk.
    pub fn live_value_bytes(&self) -> LedgerResult<LedgerBytes> {
        let sum = |keyspace: &Keyspace| -> LedgerResult<u64> {
            let mut bytes = 0u64;
            for item in keyspace.iter() {
                let (key, value) = item.into_inner()?;
                bytes += (key.len() + value.len()) as u64;
            }
            Ok(bytes)
        };
        Ok(LedgerBytes {
            operations: sum(&self.operations)? + sum(&self.partition_index)?,
            redacted: sum(&self.redacted_log)?,
            chain: sum(&self.node_log)?,
            outbox: sum(&self.outbox)?,
            inbox: sum(&self.inbox)?,
        })
    }
}

/// The newest keyed write of one author to one row, as the retention scan
/// recorded it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetainedRow {
    pub node_seq: u64,
    pub op_id: OperationId,
    /// Statement identity of an `UPDATE`; `None` for an `INSERT` or `DELETE`,
    /// which no later write supersedes.
    pub update_statement: Option<[u8; 32]>,
}

/// Live bytes per ledger area, see `FjallSyncLedgerStore::live_value_bytes`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LedgerBytes {
    pub operations: u64,
    pub redacted: u64,
    pub chain: u64,
    pub outbox: u64,
    pub inbox: u64,
}

impl LedgerBytes {
    pub fn total(&self) -> u64 {
        self.operations + self.redacted + self.chain + self.outbox + self.inbox
    }
}

fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn retention_key(kind: u8, id: &[u8]) -> Vec<u8> {
    let mut key = vec![kind, SEP];
    key.extend_from_slice(id);
    key
}

fn retention_author_key(kind: u8, author: &str, key: &[u8; 32]) -> Vec<u8> {
    let mut out = retention_key(kind, author.as_bytes());
    out.push(SEP);
    out.extend_from_slice(key);
    out
}

impl SyncLedgerStore for FjallSyncLedgerStore {
    fn append_operation(
        &self,
        operation: NewSyncOperation,
        signer: &dyn SyncOperationSigner,
    ) -> LedgerResult<AppendResult> {
        let _guard = self.append_lock.lock();
        let local_node = signer.node_id().to_string();
        let partition_id = operation.partition_id.clone();
        let previous_head = self.load_node_head(&local_node)?;
        let previous_hash = previous_head.as_ref().map(|head| head.last_hash);
        let node_seq = previous_head
            .as_ref()
            .map_or(1, |head| head.last_seq.saturating_add(1));
        let operation = SyncOperation::from_new(operation, node_seq, previous_hash, signer)?;
        operation.validate_integrity()?;
        let head = NodeHead {
            node_id: local_node.clone(),
            last_seq: node_seq,
            last_hash: operation.operation_hash,
        };

        let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));
        batch.insert(
            &self.operations,
            operation.op_id.as_bytes().to_vec(),
            encode(&operation)?,
        );
        batch.insert(
            &self.node_log,
            node_log_key(&local_node, node_seq),
            operation.op_id.as_bytes().to_vec(),
        );
        batch.insert(
            &self.partition_index,
            partition_index_key(&partition_id, operation.op_id),
            Vec::new(),
        );
        batch.insert(&self.node_heads, local_node.as_bytes(), encode(&head)?);
        batch.commit()?;

        Ok(AppendResult {
            op_id: operation.op_id,
            operation_hash: operation.operation_hash,
            previous_node_hash: previous_hash,
            node_seq,
        })
    }

    fn get_operations(&self, query: OperationQuery) -> LedgerResult<Vec<SyncOperation>> {
        let mut operations = Vec::new();
        let prefix = partition_prefix(&query.partition_id);
        for item in self.partition_index.prefix(&prefix) {
            let (key, _) = item.into_inner()?;
            let Some(op_id) = op_id_from_partition_index_key(key.as_ref()) else {
                continue;
            };
            let Some(value) = self.operations.get(op_id.as_bytes())? else {
                continue;
            };
            operations.push(decode(value.as_ref())?);
            if query.limit.is_some_and(|limit| operations.len() >= limit) {
                break;
            }
        }
        Ok(operations)
    }

    fn list_operation_summaries(&self) -> LedgerResult<Vec<OperationSummary>> {
        let mut live: HashSet<Vec<u8>> = HashSet::new();
        let mut summaries = Vec::new();
        for item in self.operations.iter() {
            let (key, value) = item.into_inner()?;
            let summary = match self.operation_summaries.get(key.as_ref())? {
                Some(cached) => decode::<OperationSummary>(cached.as_ref())?,
                None => {
                    let operation: SyncOperation = decode(value.as_ref())?;
                    let summary = OperationSummary::from_operation(&operation);
                    self.operation_summaries
                        .insert(key.as_ref(), encode(&summary)?)?;
                    summary
                }
            };
            live.insert(key.to_vec());
            summaries.push(summary);
        }
        // Compaction and partition resets drop operations; reap their summaries.
        let mut stale = Vec::new();
        for item in self.operation_summaries.iter() {
            let key = item.key()?;
            if !live.contains(key.as_ref()) {
                stale.push(key.to_vec());
            }
        }
        for key in stale {
            self.operation_summaries.remove(key)?;
        }
        Ok(summaries)
    }

    fn count_operations(&self) -> LedgerResult<usize> {
        let mut count = 0usize;
        for item in self.operations.iter() {
            item.key()?;
            count += 1;
        }
        Ok(count)
    }

    fn get_node_operations(&self, query: NodeLogQuery) -> LedgerResult<Vec<SyncOperation>> {
        let mut operations = Vec::new();
        let prefix = node_prefix(&query.node_id);
        for item in self.node_log.prefix(&prefix) {
            let (key, value) = item.into_inner()?;
            let Some(node_seq) = node_seq_from_node_log_key(key.as_ref()) else {
                continue;
            };
            if query.from_node_seq.is_some_and(|from| node_seq < from) {
                continue;
            }
            if query.to_node_seq.is_some_and(|to| node_seq > to) {
                continue;
            }
            let op_id = operation_id_from_bytes(value.as_ref())?;
            let Some(op_value) = self.operations.get(op_id.as_bytes())? else {
                continue;
            };
            operations.push(decode(op_value.as_ref())?);
            if query.limit.is_some_and(|limit| operations.len() >= limit) {
                break;
            }
        }
        Ok(operations)
    }

    fn get_node_chain_entries(&self, query: NodeLogQuery) -> LedgerResult<Vec<NodeChainEntry>> {
        let mut entries = Vec::new();
        let prefix = node_prefix(&query.node_id);
        for item in self.node_log.prefix(&prefix) {
            let (key, value) = item.into_inner()?;
            let Some(node_seq) = node_seq_from_node_log_key(key.as_ref()) else {
                continue;
            };
            if query.from_node_seq.is_some_and(|from| node_seq < from) {
                continue;
            }
            if query.to_node_seq.is_some_and(|to| node_seq > to) {
                continue;
            }
            let op_id = operation_id_from_bytes(value.as_ref())?;
            // Prefer the full op; fall back to the redacted placeholder. A node_log
            // entry whose content row was compacted away AND has no redacted record
            // is simply skipped - the caller's compaction-floor escalation handles
            // a requester sitting below the floor.
            if let Some(op_value) = self.operations.get(op_id.as_bytes())? {
                entries.push(NodeChainEntry::Full(decode(op_value.as_ref())?));
            } else if let Some(red_value) = self.redacted_log.get(op_id.as_bytes())? {
                entries.push(NodeChainEntry::Redacted(decode(red_value.as_ref())?));
            }
            if query.limit.is_some_and(|limit| entries.len() >= limit) {
                break;
            }
        }
        Ok(entries)
    }

    fn get_operation(&self, op_id: OperationId) -> LedgerResult<SyncOperation> {
        let operation = self
            .operations
            .get(op_id.as_bytes())?
            .ok_or(SyncLedgerError::OperationNotFound(op_id))?;
        decode(operation.as_ref())
    }

    fn get_node_log_entry(
        &self,
        node_id: &str,
        node_seq: u64,
    ) -> LedgerResult<Option<OperationId>> {
        match self.node_log.get(node_log_key(node_id, node_seq))? {
            Some(value) => Ok(Some(operation_id_from_bytes(value.as_ref())?)),
            None => Ok(None),
        }
    }

    fn earliest_live_node_seq(&self, node_id: &str) -> LedgerResult<Option<u64>> {
        // node_log is keyed node_id||0x00||node_seq.be, so the prefix scan yields
        // seqs in ascending order; the first entry whose `operations` row still
        // exists AND was minted under the live epoch is the earliest position we
        // can relay. An op kept under an abandoned epoch is not servable: every
        // peer's admission fences on the current epoch, so relaying it can never
        // advance a requester's frontier - treating it as live would also anchor
        // the serving floor below the first admissible position and make the
        // served slice gap across the epoch boundary.
        let current_epoch = self.current_epoch()?;
        let prefix = node_prefix(node_id);
        for item in self.node_log.prefix(&prefix) {
            let (key, value) = item.into_inner()?;
            let Some(node_seq) = node_seq_from_node_log_key(key.as_ref()) else {
                continue;
            };
            let op_id = operation_id_from_bytes(value.as_ref())?;
            if let Some(op_bytes) = self.operations.get(op_id.as_bytes())? {
                let operation: SyncOperation = decode(op_bytes.as_ref())?;
                if operation.body.epoch == current_epoch {
                    return Ok(Some(node_seq));
                }
            }
        }
        Ok(None)
    }

    fn put_in_outbox(&self, target: SyncTarget, op_id: OperationId) -> LedgerResult<()> {
        let entry = OutboxEntry {
            target: target.clone(),
            op_id,
            delivered: false,
            acknowledged: false,
            retry_count: 0,
        };
        let mut pending = self.pending.lock();
        let place = pending.outbox_place(&entry, &self.operations)?;
        self.outbox
            .insert(outbox_key(&target, op_id), encode(&entry)?)?;
        pending.track_outbox(&entry, place);
        drop(pending);
        self.persist()
    }

    fn get_outbox_entry(
        &self,
        target: SyncTarget,
        op_id: OperationId,
    ) -> LedgerResult<OutboxEntry> {
        load_outbox_entry(&self.outbox, &target, op_id)
    }

    fn list_pending_outbox(
        &self,
        target: SyncTarget,
        limit: usize,
    ) -> LedgerResult<Vec<OutboxEntry>> {
        let candidates = match self.pending.lock().outbox.get(target.as_str()) {
            Some(queue) => queue.oldest(limit),
            None => return Ok(Vec::new()),
        };
        let pending_row = |op_id| match load_outbox_entry(&self.outbox, &target, op_id) {
            Ok(entry) if !entry.acknowledged => Ok(Some(entry)),
            Ok(_) | Err(SyncLedgerError::OutboxEntryNotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        };
        let mut entries = Vec::with_capacity(candidates.len());
        let mut stale = Vec::new();
        for op_id in candidates {
            match pending_row(op_id)? {
                Some(entry) => entries.push(entry),
                None => stale.push(op_id),
            }
        }
        // A row that vanished or was acknowledged behind the index's back would
        // otherwise hold a slot at the head of the queue forever. It is read
        // again under the lock: a write that queued it again since the read
        // above held the lock for its whole cycle, and its entry stays.
        if !stale.is_empty() {
            let mut pending = self.pending.lock();
            for op_id in stale {
                if pending_row(op_id)?.is_none() {
                    if let Some(queue) = pending.outbox.get_mut(target.as_str()) {
                        queue.remove(&op_id);
                    }
                }
            }
        }
        Ok(entries)
    }

    fn list_outbox_for_operation(&self, op_id: OperationId) -> LedgerResult<Vec<OutboxEntry>> {
        let targets: Vec<String> = self.pending.lock().outbox_targets.iter().cloned().collect();
        let mut entries = Vec::new();
        for target in targets {
            let target = SyncTarget::new(target)?;
            match load_outbox_entry(&self.outbox, &target, op_id) {
                Ok(entry) => entries.push(entry),
                Err(SyncLedgerError::OutboxEntryNotFound { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(entries)
    }

    fn put_verified_in_inbox(
        &self,
        source: PeerId,
        operation: SyncOperation,
        verifier: &dyn SyncOperationVerifier,
    ) -> LedgerResult<()> {
        verifier.verify_operation_signature(&operation)?;
        // Environment fence FIRST (ROADMAP Z12, P1-4): a cross-environment op
        // with a HIGHER epoch must never fall through to the epoch check below,
        // because an `EpochMismatch` there triggers `note_epoch_mismatch` ->
        // `spawn_epoch_reconcile_adopts` -> a full baseline pull from the
        // sender. Checking environment first turns that case into a plain
        // `EnvironmentMismatch` (dropped, never repaired) instead of a
        // cross-environment baseline adopt. Independent from `epoch` - never
        // conflated with it (pitfall #4: a schema migration inside one
        // environment still bumps only `epoch`).
        // A reset must see the admitted row or have finished before
        // these checks. A stale check cannot outlive the reset.
        let mut pending = self.pending.lock();
        let local_environment = self.current_environment()?;
        if operation.body.environment != local_environment {
            return Err(SyncLedgerError::EnvironmentMismatch {
                expected: local_environment,
                actual: operation.body.environment,
            });
        }
        let local_epoch = self.current_epoch()?;
        if operation.body.epoch != local_epoch {
            return Err(SyncLedgerError::EpochMismatch {
                expected: local_epoch,
                actual: operation.body.epoch.clone(),
            });
        }
        // A re-delivery of an op already present: if it previously failed (data
        // conflict) or was deferred for ordering, reset it to a fresh retryable
        // state. A repair pull that finally brings the prerequisite INSERT relies
        // on this - otherwise the stuck UPDATE would never be retried again.
        if let Some(existing) = self.inbox.get(inbox_key(&source, operation.op_id))? {
            let mut entry: InboxEntry = decode(existing.as_ref())?;
            if entry.applied || (!entry.conflicted && entry.deferred_count == 0) {
                return Ok(());
            }
            entry.conflicted = false;
            entry.conflict_message = None;
            entry.deferred_count = 0;
            let key = inbox_key(&source, entry.operation.op_id);
            self.inbox.insert(&key, encode(&entry)?)?;
            pending.track_inbox(&key, &entry);
            drop(pending);
            return self.persist();
        }
        let entry = InboxEntry {
            source: source.clone(),
            operation,
            applied: false,
            conflicted: false,
            conflict_message: None,
            deferred_count: 0,
            ordering_exhausted: false,
            reopen_cycles: 0,
            schema_pending: false,
            settled_at_ms: 0,
        };
        let key = inbox_key(&source, entry.operation.op_id);
        self.inbox.insert(&key, encode(&entry)?)?;
        pending.track_inbox(&key, &entry);
        drop(pending);
        self.persist()
    }

    fn admit_verified_operation(
        &self,
        source: PeerId,
        operation: SyncOperation,
        frontier: NodeFrontierEntry,
        verifier: &dyn SyncOperationVerifier,
    ) -> LedgerResult<()> {
        verifier.verify_operation_signature(&operation)?;
        // Environment fence FIRST - see `put_verified_in_inbox` above (P1-4):
        // must run before the epoch check so a cross-environment op never
        // reaches `EpochMismatch`/the baseline-adopt path.
        // A reset must see the admitted row or have finished before
        // these checks. A stale check cannot outlive the reset.
        let mut pending = self.pending.lock();
        let local_environment = self.current_environment()?;
        if operation.body.environment != local_environment {
            return Err(SyncLedgerError::EnvironmentMismatch {
                expected: local_environment,
                actual: operation.body.environment,
            });
        }
        let local_epoch = self.current_epoch()?;
        if operation.body.epoch != local_epoch {
            return Err(SyncLedgerError::EpochMismatch {
                expected: local_epoch,
                actual: operation.body.epoch.clone(),
            });
        }
        // A foreign op must land on the SAME per-node axis a local mint writes to
        // (`operations` + `node_log` + `partition_index`), not only in the inbox.
        // Without it `get_node_log_entry(foreign_node, seq)` is always None, so an
        // equivocation below the frontier (a different op at an already-recorded
        // (node, seq)) cannot be detected and is silently swallowed as AlreadyKnown.
        // It also makes foreign chains content-resolvable for relay/escalation and
        // visible to materialization. We do NOT touch `node_heads`: that axis is the
        // LOCAL mint's chain head only; a foreign node's frontier lives in
        // `node_frontier`. These two write paths never collide: inbox is the
        // not-yet-applied apply queue (drained via `mark_inbox_applied`), while
        // operations/partition_index are the ledger VIEW (snapshot/merkle/relay),
        // never a second apply path. Materialization is idempotent per resource
        // version, so even if a partition scan ever re-observed an applied op it
        // would not double-apply.
        let actor_node_id = operation.body.actor_node_id.clone();
        let node_seq = operation.body.node_seq;
        let partition_id = operation.body.partition_id.clone();
        let op_id = operation.op_id;
        let operation_bytes = encode(&operation)?;

        // Build the inbox entry, preserving the re-delivery reset semantics of
        // `put_verified_in_inbox` (a previously failed/deferred op becomes fresh
        // again), then commit it together with the frontier advance in one batch.
        let inbox_key = inbox_key(&source, op_id);
        let entry = match self.inbox.get(&inbox_key)? {
            Some(existing) => {
                let mut entry: InboxEntry = decode(existing.as_ref())?;
                if entry.applied || (!entry.conflicted && entry.deferred_count == 0) {
                    // Already in a clean/applied state: nothing to rewrite for the
                    // inbox, but the frontier advance and the per-node axis must
                    // still be durable (a re-delivery of an op we hold).
                    let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));
                    batch.insert(&self.operations, op_id.as_bytes().to_vec(), operation_bytes);
                    // Upgrade redacted→full: if we previously held this position
                    // only as a redacted placeholder, the full body now supersedes
                    // it. Same op_id, so this is a completion, not a fork.
                    batch.remove(&self.redacted_log, op_id.as_bytes().to_vec());
                    batch.insert(
                        &self.node_log,
                        node_log_key(&actor_node_id, node_seq),
                        op_id.as_bytes().to_vec(),
                    );
                    batch.insert(
                        &self.partition_index,
                        partition_index_key(&partition_id, op_id),
                        Vec::new(),
                    );
                    let persisted = self.frontier_to_persist(frontier)?;
                    batch.insert(
                        &self.node_frontier,
                        persisted.node_id.as_bytes().to_vec(),
                        encode(&persisted)?,
                    );
                    batch.commit()?;
                    return Ok(());
                }
                entry.conflicted = false;
                entry.conflict_message = None;
                entry.deferred_count = 0;
                entry
            }
            None => InboxEntry {
                source: source.clone(),
                operation,
                applied: false,
                conflicted: false,
                conflict_message: None,
                deferred_count: 0,
                ordering_exhausted: false,
                reopen_cycles: 0,
                schema_pending: false,
                settled_at_ms: 0,
            },
        };

        let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));
        batch.insert(&self.inbox, inbox_key.clone(), encode(&entry)?);
        batch.insert(&self.operations, op_id.as_bytes().to_vec(), operation_bytes);
        // Upgrade redacted→full: a placeholder previously held at this op_id is
        // superseded by the full body. Same op_id, so a completion, not a fork.
        batch.remove(&self.redacted_log, op_id.as_bytes().to_vec());
        batch.insert(
            &self.node_log,
            node_log_key(&actor_node_id, node_seq),
            op_id.as_bytes().to_vec(),
        );
        batch.insert(
            &self.partition_index,
            partition_index_key(&partition_id, op_id),
            Vec::new(),
        );
        let persisted = self.frontier_to_persist(frontier)?;
        batch.insert(
            &self.node_frontier,
            persisted.node_id.as_bytes().to_vec(),
            encode(&persisted)?,
        );
        batch.commit()?;
        pending.track_inbox(&inbox_key, &entry);
        Ok(())
    }

    fn admit_redacted_operation(
        &self,
        record: RedactedRecord,
        frontier: NodeFrontierEntry,
        verifier: &dyn SyncOperationVerifier,
    ) -> LedgerResult<()> {
        verifier.verify_redacted_signature(&record)?;
        // No environment/epoch fence here, unlike `put_verified_in_inbox`/
        // `admit_verified_operation` (ROADMAP Z12, P3 - deliberate, low
        // impact): `RedactedRecord` carries no `environment`/`epoch` fields
        // to fence against (it is content-blind by design - op_id/hash/
        // actor/seq/prev_hash/signature only), and admitting one from a
        // cross-environment peer never leaks or materializes any content -
        // it only advances THAT peer's per-node chain-continuity bookkeeping
        // (equivocation guard + frontier), never `inbox`/`operations`. A
        // future fence would need to add `environment` to `RedactedRecord`
        // itself (append-only, mirroring `SyncOperationBody`), which is not
        // worth the wire-format churn for a placeholder that never touches
        // real data.
        //
        // A redacted op only advances the per-node chain axis. It is recorded on
        // `node_log` (so equivocation detection and chain continuity resolve at
        // this seq) and in `redacted_log` (so a later full op can detect it must
        // upgrade), and it advances `node_frontier`. It NEVER touches `inbox`
        // (nothing to apply), `operations`/`partition_index` (no body to relay or
        // materialize), or `node_heads` (the local mint's chain only).
        let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));
        batch.insert(
            &self.redacted_log,
            record.op_id.as_bytes().to_vec(),
            encode(&record)?,
        );
        batch.insert(
            &self.node_log,
            node_log_key(&record.actor_node_id, record.node_seq),
            record.op_id.as_bytes().to_vec(),
        );
        batch.insert(
            &self.node_frontier,
            frontier.node_id.as_bytes().to_vec(),
            encode(&frontier)?,
        );
        batch.commit()?;
        Ok(())
    }

    fn get_redacted_record(&self, op_id: OperationId) -> LedgerResult<Option<RedactedRecord>> {
        match self.redacted_log.get(op_id.as_bytes())? {
            Some(value) => Ok(Some(decode(value.as_ref())?)),
            None => Ok(None),
        }
    }

    fn get_inbox_entry(&self, source: PeerId, op_id: OperationId) -> LedgerResult<InboxEntry> {
        load_inbox_entry(&self.inbox, &source, op_id)
    }

    fn list_unapplied_inbox(&self, limit: usize) -> LedgerResult<Vec<InboxEntry>> {
        let candidates = self.pending.lock().inbox.active.oldest(limit);
        self.unapplied_inbox_entries(candidates)
    }

    fn mark_inbox_applied(&self, source: PeerId, op_id: OperationId) -> LedgerResult<()> {
        self.modify_inbox_entry(&source, op_id, |entry| {
            entry.applied = true;
            entry.conflicted = false;
            entry.ordering_exhausted = false;
            entry.schema_pending = false;
            entry.conflict_message = None;
            entry.deferred_count = 0;
            entry.settled_at_ms = wall_clock_ms();
        })
    }

    fn mark_inbox_ordering_exhausted(
        &self,
        source: PeerId,
        op_id: OperationId,
        message: String,
    ) -> LedgerResult<()> {
        self.modify_inbox_entry(&source, op_id, |entry| {
            entry.conflicted = true;
            entry.ordering_exhausted = entry.reopen_cycles < MAX_ORDERING_REOPEN_CYCLES;
            entry.deferred_count = 0;
            entry.conflict_message = Some(message);
            entry.settled_at_ms = wall_clock_ms();
        })
    }

    fn reopen_ordering_exhausted(&self) -> LedgerResult<usize> {
        let mut pending = self.pending.lock();
        if pending.exhausted.is_empty() {
            return Ok(0);
        }
        let keys: Vec<Vec<u8>> = pending.exhausted.iter().cloned().collect();
        let mut reopened = 0usize;
        for key in keys {
            let Some(value) = self.inbox.get(&key)? else {
                pending.exhausted.remove(&key);
                continue;
            };
            let mut entry: InboxEntry = decode(value.as_ref())?;
            if entry.applied || !entry.ordering_exhausted {
                pending.track_inbox(&key, &entry);
                continue;
            }
            entry.conflicted = false;
            entry.ordering_exhausted = false;
            entry.reopen_cycles += 1;
            entry.deferred_count = 0;
            self.inbox.insert(&key, encode(&entry)?)?;
            pending.track_inbox(&key, &entry);
            reopened += 1;
        }
        drop(pending);
        if reopened > 0 {
            self.persist()?;
        }
        Ok(reopened)
    }

    fn mark_inbox_conflicted(
        &self,
        source: PeerId,
        op_id: OperationId,
        message: String,
    ) -> LedgerResult<()> {
        self.modify_inbox_entry(&source, op_id, |entry| {
            entry.conflicted = true;
            entry.schema_pending = false;
            entry.deferred_count = 0;
            entry.conflict_message = Some(message);
            entry.settled_at_ms = wall_clock_ms();
        })
    }

    fn mark_inbox_deferred(
        &self,
        source: PeerId,
        op_id: OperationId,
        message: String,
    ) -> LedgerResult<u32> {
        self.modify_inbox_entry(&source, op_id, |entry| {
            entry.conflicted = false;
            entry.deferred_count = entry.deferred_count.saturating_add(1);
            entry.conflict_message = Some(message);
            entry.deferred_count
        })
    }

    fn mark_delivered(&self, target: SyncTarget, op_id: OperationId) -> LedgerResult<()> {
        self.modify_outbox_entry(&target, op_id, |entry| entry.delivered = true)
    }

    fn mark_acknowledged(&self, target: SyncTarget, op_id: OperationId) -> LedgerResult<()> {
        self.modify_outbox_entry(&target, op_id, |entry| {
            entry.delivered = true;
            entry.acknowledged = true;
        })
    }

    fn remove_outbox_entry(&self, target: SyncTarget, op_id: OperationId) -> LedgerResult<()> {
        let mut pending = self.pending.lock();
        self.outbox.remove(outbox_key(&target, op_id))?;
        if let Some(queue) = pending.outbox.get_mut(target.as_str()) {
            queue.remove(&op_id);
        }
        drop(pending);
        self.persist()
    }

    fn get_node_frontier(&self, node_id: &str) -> LedgerResult<Option<NodeFrontierEntry>> {
        match self.node_frontier.get(node_id.as_bytes())? {
            Some(value) => Ok(Some(decode(value.as_ref())?)),
            None => Ok(None),
        }
    }

    fn save_node_frontier(&self, frontier: NodeFrontierEntry) -> LedgerResult<()> {
        self.node_frontier
            .insert(frontier.node_id.as_bytes(), encode(&frontier)?)?;
        self.persist()
    }

    fn upsert_repair_request(&self, entry: RepairQueueEntry) -> LedgerResult<()> {
        let key = repair_queue_key(&entry.peer, &entry.target_node_id);
        let entry = match self.repair_queue.get(&key)? {
            Some(value) => {
                let mut existing: RepairQueueEntry = decode(value.as_ref())?;
                // The newest request wins: `from_node_seq` is the chain's current
                // expected seq, which only grows as pulls land. Keeping the lowest
                // value re-requested the same already-known window forever.
                if entry.from_node_seq != existing.from_node_seq {
                    existing.from_node_seq = entry.from_node_seq;
                    existing.next_attempt_ms = entry.next_attempt_ms;
                    existing.retry_count = entry.retry_count;
                }
                existing
            }
            None => entry,
        };
        self.repair_queue.insert(key, encode(&entry)?)?;
        self.persist()
    }

    fn list_due_repair_requests(
        &self,
        peer: PeerId,
        now_ms: i64,
        limit: usize,
    ) -> LedgerResult<Vec<RepairQueueEntry>> {
        let mut entries = Vec::new();
        let prefix = scoped_prefix(peer.as_str());
        for item in self.repair_queue.prefix(&prefix) {
            let (_, value) = item.into_inner()?;
            let entry: RepairQueueEntry = decode(value.as_ref())?;
            if entry.next_attempt_ms > now_ms {
                continue;
            }
            entries.push(entry);
            if entries.len() >= limit {
                break;
            }
        }
        Ok(entries)
    }

    fn mark_repair_attempted(
        &self,
        peer: PeerId,
        target_node_id: &str,
        next_attempt_ms: i64,
        retry_count: u32,
    ) -> LedgerResult<()> {
        let key = repair_queue_key(&peer, target_node_id);
        if let Some(value) = self.repair_queue.get(&key)? {
            let mut entry: RepairQueueEntry = decode(value.as_ref())?;
            entry.next_attempt_ms = next_attempt_ms;
            entry.retry_count = retry_count;
            self.repair_queue.insert(key, encode(&entry)?)?;
            self.persist()?;
        }
        Ok(())
    }

    fn remove_repair_request(&self, peer: PeerId, target_node_id: &str) -> LedgerResult<()> {
        self.repair_queue
            .remove(repair_queue_key(&peer, target_node_id))?;
        self.persist()
    }

    fn save_snapshot(&self, snapshot: SyncSnapshot) -> LedgerResult<()> {
        self.snapshots.insert(
            snapshot_key(
                &snapshot.partition_id,
                snapshot.up_to_sequence,
                snapshot.snapshot_id.as_str(),
            ),
            encode(&snapshot)?,
        )?;
        self.persist()
    }

    fn get_snapshot(
        &self,
        partition: PartitionId,
        up_to_sequence: u64,
        snapshot_id: SnapshotId,
    ) -> LedgerResult<SyncSnapshot> {
        self.snapshots
            .get(snapshot_key(
                &partition,
                up_to_sequence,
                snapshot_id.as_str(),
            ))?
            .map(|value| decode(value.as_ref()))
            .transpose()?
            .ok_or_else(|| SyncLedgerError::SnapshotNotFound {
                partition: partition.as_str().to_string(),
                snapshot_id: snapshot_id.as_str().to_string(),
            })
    }

    fn latest_snapshot(
        &self,
        partition: PartitionId,
        up_to_sequence: Option<u64>,
    ) -> LedgerResult<Option<SyncSnapshot>> {
        let prefix = partition_prefix(&partition);
        let mut latest: Option<SyncSnapshot> = None;
        for item in self.snapshots.prefix(&prefix) {
            let (_, value) = item.into_inner()?;
            let snapshot: SyncSnapshot = decode(value.as_ref())?;
            if up_to_sequence.is_some_and(|limit| snapshot.up_to_sequence > limit) {
                continue;
            }
            if latest
                .as_ref()
                .is_none_or(|current| snapshot.up_to_sequence > current.up_to_sequence)
            {
                latest = Some(snapshot);
            }
        }
        Ok(latest)
    }

    fn get_node_head(&self, node_id: &str) -> LedgerResult<Option<NodeHead>> {
        self.load_node_head(node_id)
    }

    fn list_outbox_for_partition(
        &self,
        partition: PartitionId,
        _up_to_sequence: u64,
    ) -> LedgerResult<Vec<OutboxEntry>> {
        let mut entries = Vec::new();
        for item in self.outbox.iter() {
            let (_, value) = item.into_inner()?;
            let entry: OutboxEntry = decode(value.as_ref())?;
            let Ok(operation) = self.get_operation(entry.op_id) else {
                continue;
            };
            // The partition no longer carries a sequence watermark, so an outbox
            // entry is in-scope purely by partition membership.
            if operation.body.partition_id == partition {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    fn compact(&self, policy: CompactionPolicy) -> LedgerResult<()> {
        let Some(keep_after_sequence) = policy.keep_operations_after_sequence else {
            return Ok(());
        };
        // `keep_after_sequence` is a 1-based materialization watermark over the
        // partition's HLC-ordered operations: drop the first `keep_after_sequence
        // - 1` of them (those a snapshot already covers). Node-log entries and the
        // node heads are left intact - only the per-partition materialization
        // index and the content row are reaped, mirroring the old behaviour.
        let keep_after = keep_after_sequence.saturating_sub(1) as usize;
        if keep_after == 0 {
            return Ok(());
        }

        // Drop the oldest operations first, in canonical materialization order, so
        // the prefix removed here matches the snapshot prefix the watermark refers
        // to even when several operations share an HLC.
        let mut ordered: Vec<SyncOperation> = Vec::new();
        let prefix = partition_prefix(&policy.partition_id);
        for item in self.partition_index.prefix(&prefix) {
            let (key, _) = item.into_inner()?;
            let Some(op_id) = op_id_from_partition_index_key(key.as_ref()) else {
                continue;
            };
            let Some(value) = self.operations.get(op_id.as_bytes())? else {
                continue;
            };
            ordered.push(decode(value.as_ref())?);
        }
        ordered.sort_by(partition_materialization_order);

        let mut pending = self.pending.lock();
        let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));
        let mut removed = Vec::with_capacity(keep_after.min(ordered.len()));
        for operation in ordered.into_iter().take(keep_after) {
            batch.remove(
                &self.partition_index,
                partition_index_key(&policy.partition_id, operation.op_id),
            );
            batch.remove(&self.operations, operation.op_id.as_bytes().to_vec());
            removed.push(operation.op_id);
        }
        batch.commit()?;
        // A pending outbox row of a removed operation is an orphan now. It
        // moves to where a rebuilt index puts it (first, for the push path
        // to reap) at once, or the process and a restart would list
        // different batches.
        let orphan = ChainPlace::orphan();
        for queue in pending.outbox.values_mut() {
            for op_id in &removed {
                if queue.contains(op_id) {
                    queue.remove(op_id);
                    queue.insert(*op_id, &orphan);
                }
            }
        }
        Ok(())
    }

    fn current_epoch(&self) -> LedgerResult<BaselineEpoch> {
        match self.meta.get(META_EPOCH_KEY)? {
            Some(value) => decode(value.as_ref()),
            // Genesis epoch: a node that has never performed a baseline reset
            // mints and accepts operations under counter 0. `origin_node` is
            // empty so any explicitly-minted epoch (counter >= 1) sorts above it.
            None => Ok(BaselineEpoch {
                counter: 0,
                origin_node: String::new(),
            }),
        }
    }

    fn set_epoch(&self, epoch: BaselineEpoch) -> LedgerResult<()> {
        self.meta.insert(META_EPOCH_KEY, encode(&epoch)?)?;
        self.persist()
    }

    fn current_environment(&self) -> LedgerResult<NodeEnvironment> {
        // In-memory cache (populated at `open_at`, kept current by
        // `set_environment`) - this is a hot path (per-op admission, per
        // outbox entry, per resolver request), never a Fjall read.
        Ok(*self.environment_cache.read())
    }

    fn set_environment(&self, environment: NodeEnvironment) -> LedgerResult<()> {
        self.meta
            .insert(META_ENVIRONMENT_KEY, encode(&environment)?)?;
        self.persist()?;
        *self.environment_cache.write() = environment;
        Ok(())
    }

    fn current_hlc(&self) -> LedgerResult<Option<HybridLogicalTimestamp>> {
        match self.meta.get(META_HLC_KEY)? {
            Some(value) => Ok(Some(decode(value.as_ref())?)),
            None => Ok(None),
        }
    }

    fn save_hlc(&self, timestamp: &HybridLogicalTimestamp) -> LedgerResult<()> {
        self.meta.insert(META_HLC_KEY, encode(timestamp)?)?;
        self.persist()
    }

    fn reset_partitions_with_prefix(
        &self,
        partition_prefix: &str,
        retain_pending: Option<&dyn Fn(&InboxEntry) -> bool>,
    ) -> LedgerResult<()> {
        let _guard = self.append_lock.lock();
        let mut pending = self.pending.lock();
        let prefix_bytes = partition_prefix.as_bytes();
        let mut batch = self.db.batch().durability(Some(PersistMode::Buffer));

        // Admission advances the foreign frontier in the same commit as
        // the inbox. Keeping an unapplied delivery therefore has to keep
        // its body and partition index in this commit too.
        let mut retained = HashSet::new();
        for item in self.inbox.iter() {
            let (key, value) = item.into_inner()?;
            let entry: InboxEntry = decode(value.as_ref())?;
            let partition = entry.operation.body.partition_id.as_str();
            if !partition.starts_with(partition_prefix) {
                continue;
            }
            if !entry.applied
                && !entry.conflicted
                && retain_pending.is_some_and(|keep| keep(&entry))
            {
                retained.insert(entry.operation.op_id);
            } else {
                batch.remove(&self.inbox, key.to_vec());
            }
        }

        // Operations are content-addressed, so the partition_index (keyed by
        // partition_id || 0x00 || op_id) is the only way to attribute an op to a
        // partition. Collect the matching op_ids and drop the content rows and
        // their partition-index entries.
        let mut matched_op_ids: HashSet<OperationId> = HashSet::new();
        for item in self.partition_index.prefix(prefix_bytes) {
            let (key, _) = item.into_inner()?;
            let Some(op_id) = op_id_from_partition_index_key(key.as_ref()) else {
                continue;
            };
            if retained.contains(&op_id) {
                continue;
            }
            batch.remove(&self.partition_index, key.to_vec());
            batch.remove(&self.operations, op_id.as_bytes().to_vec());
            matched_op_ids.insert(op_id);
        }

        // node_log (node_id||seq -> op_id), node_heads and node_frontier are the
        // per-NODE chain axis, not the per-partition materialization axis: a single
        // node writes ops across many partitions on ONE dense, monotonic node_seq
        // chain. A per-partition reset MUST leave that axis fully intact - punching
        // holes in node_log would break chain density and make the local node mint
        // duplicate node_seq positions (self-equivocation). The content rows are
        // gone, so `get_node_operations` simply skips the now-dangling op_ids
        // (it already filters entries whose `operations` row is absent), and epoch
        // fencing rejects any pre-reset operation that arrives late.

        // Snapshots are keyed by partition_prefix too.
        for item in self.snapshots.prefix(prefix_bytes) {
            let (key, _) = item.into_inner()?;
            batch.remove(&self.snapshots, key.to_vec());
        }

        // Outbox is keyed by (target, op_id) and stores no partition, so the only
        // entries we can attribute to this reset are those pointing at a core
        // operation we just removed (`matched_op_ids`). Orphaned entries (op_id
        // outside live operations) must be left untouched: their source
        // partition is unknown, so deleting them here could wipe a non-core
        // (addon/kv) orphan. The push path cleans up orphans lazily instead.
        for item in self.outbox.iter() {
            let (key, value) = item.into_inner()?;
            let entry: OutboxEntry = decode(value.as_ref())?;
            if matched_op_ids.contains(&entry.op_id) {
                batch.remove(&self.outbox, key.to_vec());
            }
        }

        batch.commit()?;
        self.rebuild_pending_index(&mut pending)?;
        drop(pending);

        // A removal only writes a tombstone; the operation bodies stay readable in
        // the table files until those are rewritten. A reset is also how bodies
        // that must not survive (a secret that once replicated through the ledger)
        // are dropped, so the keyspaces that hold bodies are compacted right away.
        // Resets are rare, which keeps the blocking compaction affordable.
        for keyspace in [&self.operations, &self.inbox, &self.snapshots] {
            keyspace.major_compact()?;
        }
        Ok(())
    }
}

/// True only for a freshly-created ledger (no chain state, no journal). Used to
/// tell a brand-new directory (just stamp the schema version) apart from a
/// populated but unversioned one (pre-fence layout - must wipe and reseed).
fn store_is_empty(store: &FjallSyncLedgerStore) -> LedgerResult<bool> {
    let any = store.node_heads.iter().next().is_some()
        || store.operations.iter().next().is_some()
        || store.node_log.iter().next().is_some()
        || store.inbox.iter().next().is_some()
        || store.outbox.iter().next().is_some();
    Ok(!any)
}

/// Removes every entry under the ledger directory so it can be re-created from a
/// clean state, without deleting the directory itself (its handle/permissions
/// may be held by the caller). The schema fence calls this after dropping the DB.
fn wipe_ledger_dir(path: &Path) -> LedgerResult<()> {
    if !path.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path).map_err(|e| SyncLedgerError::Runtime(e.to_string()))? {
        let entry = entry.map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
        let child = entry.path();
        let result = if child.is_dir() {
            std::fs::remove_dir_all(&child)
        } else {
            std::fs::remove_file(&child)
        };
        result.map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
    }
    Ok(())
}

fn load_outbox_entry(
    outbox: &Keyspace,
    target: &SyncTarget,
    op_id: OperationId,
) -> LedgerResult<OutboxEntry> {
    outbox
        .get(outbox_key(target, op_id))?
        .map(|value| decode(value.as_ref()))
        .transpose()?
        .ok_or_else(|| SyncLedgerError::OutboxEntryNotFound {
            target: target.as_str().to_string(),
            op_id,
        })
}

fn load_inbox_entry(
    inbox: &Keyspace,
    source: &PeerId,
    op_id: OperationId,
) -> LedgerResult<InboxEntry> {
    inbox
        .get(inbox_key(source, op_id))?
        .map(|value| decode(value.as_ref()))
        .transpose()?
        .ok_or_else(|| SyncLedgerError::InboxEntryNotFound {
            peer: source.as_str().to_string(),
            op_id,
        })
}

fn partition_prefix(partition: &PartitionId) -> Vec<u8> {
    let mut key = partition.as_str().as_bytes().to_vec();
    key.push(SEP);
    key
}

fn node_prefix(node_id: &str) -> Vec<u8> {
    let mut key = node_id.as_bytes().to_vec();
    key.push(SEP);
    key
}

fn node_log_key(node_id: &str, node_seq: u64) -> Vec<u8> {
    let mut key = node_prefix(node_id);
    key.extend_from_slice(&node_seq.to_be_bytes());
    key
}

fn node_seq_from_node_log_key(key: &[u8]) -> Option<u64> {
    let bytes: [u8; 8] = key.get(key.len().checked_sub(8)?..)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes))
}

fn partition_index_key(partition: &PartitionId, op_id: OperationId) -> Vec<u8> {
    let mut key = partition_prefix(partition);
    key.extend_from_slice(op_id.as_bytes());
    key
}

fn op_id_from_partition_index_key(key: &[u8]) -> Option<OperationId> {
    let bytes: [u8; 32] = key.get(key.len().checked_sub(32)?..)?.try_into().ok()?;
    Some(OperationId::from_hash(bytes))
}

fn operation_id_from_bytes(bytes: &[u8]) -> LedgerResult<OperationId> {
    let hash: [u8; 32] = bytes
        .try_into()
        .map_err(|_| SyncLedgerError::InvalidOperationIdHex {
            value: hex::encode(bytes),
        })?;
    Ok(OperationId::from_hash(hash))
}

fn outbox_key(target: &SyncTarget, op_id: OperationId) -> Vec<u8> {
    scoped_id_key(target.as_str(), op_id)
}

fn inbox_key(source: &PeerId, op_id: OperationId) -> Vec<u8> {
    scoped_id_key(source.as_str(), op_id)
}

fn scoped_id_key(scope: &str, op_id: OperationId) -> Vec<u8> {
    let mut key = scoped_prefix(scope);
    key.extend_from_slice(op_id.as_bytes());
    key
}

fn scoped_prefix(scope: &str) -> Vec<u8> {
    let mut key = scope.as_bytes().to_vec();
    key.push(SEP);
    key
}

fn repair_queue_key(peer: &PeerId, target_node_id: &str) -> Vec<u8> {
    let mut key = peer.as_str().as_bytes().to_vec();
    key.push(SEP);
    key.extend_from_slice(target_node_id.as_bytes());
    key
}

fn snapshot_key(partition: &PartitionId, sequence: u64, snapshot_id: &str) -> Vec<u8> {
    let mut key = partition_prefix(partition);
    key.extend_from_slice(&sequence.to_be_bytes());
    key.push(SEP);
    key.extend_from_slice(snapshot_id.as_bytes());
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::ledger::{
        ActionType, BaselineEpoch, Ed25519OperationSigner, FieldValue, HexNodeIdOperationVerifier,
        HybridLogicalTimestamp, SnapshotId, SyncOperationSigner,
    };
    use std::collections::BTreeMap;

    fn signer() -> Ed25519OperationSigner {
        let signing_key = crate::crypto::generate_signing_key().expect("Losowanie klucza Ed25519");
        let node_id = hex::encode(signing_key.verifying_key().to_bytes());
        Ed25519OperationSigner::new(node_id, signing_key).unwrap()
    }

    fn operation_in_partition(
        signer: &Ed25519OperationSigner,
        partition: &str,
        resource_id: &str,
    ) -> NewSyncOperation {
        let mut op = sample_operation(signer, resource_id);
        op.partition_id = PartitionId::new(partition).unwrap();
        op
    }

    fn sample_operation(signer: &Ed25519OperationSigner, resource_id: &str) -> NewSyncOperation {
        let mut changed_fields = BTreeMap::new();
        changed_fields.insert(
            "email".to_string(),
            FieldValue::String("jan@example.com".to_string()),
        );
        NewSyncOperation {
            org_id: "org_1".to_string(),
            partition_id: PartitionId::new("addon/contacts/persons").unwrap(),
            addon_id: "contacts".to_string(),
            resource_type: "person".to_string(),
            resource_id: resource_id.to_string(),
            table_name: "persons".to_string(),
            primary_key: resource_id.to_string(),
            action: ActionType::Insert,
            changed_fields,
            before_hash: None,
            after_hash: Some([7; 32]),
            actor_user_id: "user_1".to_string(),
            actor_device_id: "device_1".to_string(),
            actor_node_id: signer.node_id().to_string(),
            hlc_timestamp: HybridLogicalTimestamp {
                wall_time_ms: 1_765_000_000_000,
                logical: 0,
                node_id: signer.node_id().to_string(),
            },
            epoch: BaselineEpoch {
                counter: 0,
                origin_node: String::new(),
            },
            environment: NodeEnvironment::default(),
            payload_hash: [1; 32],
            acl_snapshot_hash: [2; 32],
            policy_epoch: 1,
            encryption_info: None,
        }
    }

    #[test]
    fn operation_summaries_are_cached_and_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let first = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();

        let summaries = store.list_operation_summaries().unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].op_id, first.op_id);
        assert_eq!(summaries[0].resource_id, "person_1");
        assert_eq!(store.count_operations().unwrap(), 1);

        // A cached summary is served from its own keyspace, not re-derived from the body.
        assert!(store
            .operation_summaries
            .get(first.op_id.as_bytes())
            .unwrap()
            .is_some());

        let second = store
            .append_operation(sample_operation(&signer, "person_2"), &signer)
            .unwrap();
        assert_eq!(store.list_operation_summaries().unwrap().len(), 2);

        // Dropping the content row must drop its summary on the next walk.
        store.operations.remove(second.op_id.as_bytes()).unwrap();
        let remaining = store.list_operation_summaries().unwrap();
        assert_eq!(remaining.len(), 1);
        assert!(store
            .operation_summaries
            .get(second.op_id.as_bytes())
            .unwrap()
            .is_none());
    }

    #[test]
    fn append_operation_persists_hash_chain() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();

        let first = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let second = store
            .append_operation(sample_operation(&signer, "person_2"), &signer)
            .unwrap();

        assert_eq!(first.node_seq, 1);
        assert_eq!(second.node_seq, 2);
        assert_eq!(second.previous_node_hash, Some(first.operation_hash));
    }

    #[test]
    fn admit_redacted_records_node_log_and_advances_frontier() {
        // A redacted placeholder advances the per-node chain axis (node_log +
        // node_frontier) and is content-addressable by op_id, but never lands in
        // the inbox or the partition view - there is nothing to materialize.
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let op = SyncOperation::from_new(sample_operation(&signer, "person_1"), 1, None, &signer)
            .unwrap();
        let record = RedactedRecord {
            op_id: op.op_id,
            operation_hash: op.operation_hash,
            actor_node_id: op.body.actor_node_id.clone(),
            node_seq: 1,
            prev_node_hash: None,
            signature: op.signature.clone(),
        };

        store
            .admit_redacted_operation(
                record.clone(),
                NodeFrontierEntry {
                    node_id: op.body.actor_node_id.clone(),
                    last_seq: 1,
                    last_hash: op.operation_hash,
                },
                &HexNodeIdOperationVerifier,
            )
            .unwrap();

        // node_log resolves the position (so equivocation detection works) and the
        // redacted record is retrievable, but the inbox stays empty.
        assert_eq!(
            store.get_node_log_entry(signer.node_id(), 1).unwrap(),
            Some(op.op_id)
        );
        assert!(store.get_redacted_record(op.op_id).unwrap().is_some());
        assert!(store.list_unapplied_inbox(16).unwrap().is_empty());
        assert!(store.get_operation(op.op_id).is_err());
        assert_eq!(
            store
                .get_node_frontier(signer.node_id())
                .unwrap()
                .unwrap()
                .last_seq,
            1
        );
    }

    #[test]
    fn full_op_upgrade_removes_redacted_record() {
        // A full op for the same op_id supersedes a redacted placeholder: the
        // redacted row is removed and the body becomes materializable. Same op_id,
        // so this is a completion, not a fork.
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let op = SyncOperation::from_new(sample_operation(&signer, "person_1"), 1, None, &signer)
            .unwrap();
        let source = PeerId::new("peer-x").unwrap();
        let frontier = NodeFrontierEntry {
            node_id: op.body.actor_node_id.clone(),
            last_seq: 1,
            last_hash: op.operation_hash,
        };
        store
            .admit_redacted_operation(
                RedactedRecord {
                    op_id: op.op_id,
                    operation_hash: op.operation_hash,
                    actor_node_id: op.body.actor_node_id.clone(),
                    node_seq: 1,
                    prev_node_hash: None,
                    signature: op.signature.clone(),
                },
                frontier.clone(),
                &HexNodeIdOperationVerifier,
            )
            .unwrap();
        assert!(store.get_redacted_record(op.op_id).unwrap().is_some());

        store
            .admit_verified_operation(source, op.clone(), frontier, &HexNodeIdOperationVerifier)
            .unwrap();

        assert!(store.get_redacted_record(op.op_id).unwrap().is_none());
        assert!(store.get_operation(op.op_id).is_ok());
        assert_eq!(store.list_unapplied_inbox(16).unwrap().len(), 1);
    }

    #[test]
    fn baseline_reset_marker_survives_crash_before_reseed() {
        // The schema fence stamps schema v2 AND a durable reseed marker in one
        // persist. If the boot crashes after that stamp but before the runtime
        // bumps the epoch + reseeds, the next boot must STILL see the marker and
        // repeat the reseed - otherwise the v2 stamp suppresses the wipe and the
        // local mint restarts node_seq=1 under genesis epoch (self-equivocation).
        let dir = tempfile::tempdir().unwrap();

        // Seed a populated, STALE-schema ledger: write some chain state, then
        // stamp an old schema version so the next open trips the fence.
        {
            let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
            let signer = signer();
            store
                .append_operation(sample_operation(&signer, "person_1"), &signer)
                .unwrap();
            store
                .meta
                .insert(
                    META_SCHEMA_KEY,
                    encode(&(LEDGER_SCHEMA_VERSION - 1)).unwrap(),
                )
                .unwrap();
            store.persist().unwrap();
        }

        // First post-upgrade open: wipes, stamps v2, sets the durable marker.
        {
            let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
            assert!(
                store.needs_baseline_reset(),
                "stale-schema open must flag a baseline reset"
            );
            // Simulate a crash here: the runtime never ran the reseed, so the
            // marker is NOT cleared.
        }

        // Crash-recovery open: schema is already v2, but the marker persisted, so
        // the reset is still owed.
        {
            let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
            assert!(
                store.needs_baseline_reset(),
                "marker must survive a crash before the reseed completed"
            );
            // Now the runtime completes the reseed and clears the marker.
            store.clear_baseline_reset_marker().unwrap();
        }

        // Subsequent opens see a clean, current ledger: no reset owed.
        {
            let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
            assert!(
                !store.needs_baseline_reset(),
                "cleared marker must not re-trigger a reset"
            );
        }
    }

    #[test]
    fn get_node_operations_returns_node_chain_range() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        store
            .append_operation(sample_operation(&signer, "person_2"), &signer)
            .unwrap();

        let operations = store
            .get_node_operations(NodeLogQuery {
                node_id: signer.node_id().to_string(),
                from_node_seq: Some(2),
                to_node_seq: Some(2),
                limit: None,
            })
            .unwrap();

        assert_eq!(operations.len(), 1);
        assert_eq!(operations[0].body.resource_id, "person_2");
    }

    #[test]
    fn get_operation_uses_operation_id_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();

        let operation = store.get_operation(append.op_id).unwrap();

        assert_eq!(operation.op_id, append.op_id);
    }

    #[test]
    fn outbox_tracks_delivery_and_ack() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let target = SyncTarget::new("node_b").unwrap();

        store.put_in_outbox(target.clone(), append.op_id).unwrap();
        let pending = store.list_pending_outbox(target.clone(), 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].op_id, append.op_id);
        store.mark_delivered(target.clone(), append.op_id).unwrap();
        store.mark_acknowledged(target, append.op_id).unwrap();

        let entry = store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), append.op_id)
            .unwrap();
        assert!(entry.delivered);
        assert!(entry.acknowledged);
        let pending = store
            .list_pending_outbox(SyncTarget::new("node_b").unwrap(), 10)
            .unwrap();
        assert!(pending.is_empty());
    }

    #[test]
    fn inbox_persists_received_operation() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let operation = store.get_operation(append.op_id).unwrap();
        let source = PeerId::new("node_b").unwrap();

        store
            .put_verified_in_inbox(source.clone(), operation, &HexNodeIdOperationVerifier)
            .unwrap();
        let pending = store.list_unapplied_inbox(10).unwrap();
        assert_eq!(pending.len(), 1);
        let entry = store.get_inbox_entry(source, append.op_id).unwrap();

        assert_eq!(entry.operation.op_id, append.op_id);
        assert!(!entry.applied);
    }

    #[test]
    fn inbox_marks_entry_applied() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let operation = store.get_operation(append.op_id).unwrap();
        let source = PeerId::new("node_b").unwrap();

        store
            .put_verified_in_inbox(
                source.clone(),
                operation.clone(),
                &HexNodeIdOperationVerifier,
            )
            .unwrap();
        store
            .mark_inbox_applied(source.clone(), append.op_id)
            .unwrap();
        store
            .put_verified_in_inbox(source.clone(), operation, &HexNodeIdOperationVerifier)
            .unwrap();

        let entry = store.get_inbox_entry(source, append.op_id).unwrap();
        assert!(entry.applied);
        assert!(!entry.conflicted);
        assert!(store.list_unapplied_inbox(10).unwrap().is_empty());
    }

    #[test]
    fn inbox_marks_entry_conflicted() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let operation = store.get_operation(append.op_id).unwrap();
        let source = PeerId::new("node_b").unwrap();

        store
            .put_verified_in_inbox(source.clone(), operation, &HexNodeIdOperationVerifier)
            .unwrap();
        store
            .mark_inbox_conflicted(
                source.clone(),
                append.op_id,
                "sql constraint violation".to_string(),
            )
            .unwrap();

        let entry = store.get_inbox_entry(source, append.op_id).unwrap();
        assert!(!entry.applied);
        assert!(entry.conflicted);
        assert_eq!(
            entry.conflict_message.as_deref(),
            Some("sql constraint violation")
        );
        assert!(store.list_unapplied_inbox(10).unwrap().is_empty());
    }

    #[test]
    fn inbox_rejects_invalid_signature() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let mut operation = store.get_operation(append.op_id).unwrap();
        operation.signature[0] ^= 0x01;

        let result = store.put_verified_in_inbox(
            PeerId::new("node_b").unwrap(),
            operation,
            &HexNodeIdOperationVerifier,
        );

        assert!(matches!(
            result,
            Err(SyncLedgerError::InvalidSignature { .. })
        ));
    }

    #[test]
    fn node_frontier_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let frontier = NodeFrontierEntry {
            node_id: "node_b".to_string(),
            last_seq: 7,
            last_hash: [9; 32],
        };

        store.save_node_frontier(frontier.clone()).unwrap();
        let loaded = store.get_node_frontier("node_b").unwrap();

        assert_eq!(loaded, Some(frontier));
    }

    #[test]
    fn repair_queue_persists_due_requests() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let peer = PeerId::new("node_b").unwrap();
        let target_node = "node_author";
        store
            .upsert_repair_request(RepairQueueEntry {
                peer: peer.clone(),
                target_node_id: target_node.to_string(),
                from_node_seq: 4,
                next_attempt_ms: 100,
                retry_count: 0,
            })
            .unwrap();
        store
            .mark_repair_attempted(peer.clone(), target_node, 500, 1)
            .unwrap();
        drop(store);

        let reopened = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert!(reopened
            .list_due_repair_requests(peer.clone(), 200, 10)
            .unwrap()
            .is_empty());
        let due = reopened
            .list_due_repair_requests(peer.clone(), 500, 10)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].from_node_seq, 4);
        assert_eq!(due[0].retry_count, 1);

        reopened
            .remove_repair_request(peer.clone(), target_node)
            .unwrap();
        assert!(reopened
            .list_due_repair_requests(peer, 1_000, 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn ordering_exhausted_entry_is_reopened_a_bounded_number_of_times() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let operation = store.get_operation(append.op_id).unwrap();
        let source = PeerId::new("node_b").unwrap();
        store
            .put_verified_in_inbox(source.clone(), operation, &HexNodeIdOperationVerifier)
            .unwrap();

        for cycle in 0..MAX_ORDERING_REOPEN_CYCLES {
            store
                .mark_inbox_ordering_exhausted(source.clone(), append.op_id, "gap".into())
                .unwrap();
            let entry = store.get_inbox_entry(source.clone(), append.op_id).unwrap();
            assert_eq!(entry.reopen_cycles, cycle);
            assert_eq!(store.reopen_ordering_exhausted().unwrap(), 1);
        }
        store
            .mark_inbox_ordering_exhausted(source.clone(), append.op_id, "gap".into())
            .unwrap();
        assert_eq!(store.reopen_ordering_exhausted().unwrap(), 0);
        let entry = store.get_inbox_entry(source, append.op_id).unwrap();
        assert!(entry.conflicted && !entry.ordering_exhausted);
        assert_eq!(entry.reopen_cycles, MAX_ORDERING_REOPEN_CYCLES);
    }

    #[test]
    fn newer_repair_request_replaces_an_older_window() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let peer = PeerId::new("node_b").unwrap();
        for from_node_seq in [4, 260] {
            store
                .upsert_repair_request(RepairQueueEntry {
                    peer: peer.clone(),
                    target_node_id: "node_author".to_string(),
                    from_node_seq,
                    next_attempt_ms: 100,
                    retry_count: 3,
                })
                .unwrap();
        }
        let due = store.list_due_repair_requests(peer, 100, 10).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].from_node_seq, 260);
    }

    #[test]
    fn parallel_repair_windows_for_one_author_leave_a_single_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(FjallSyncLedgerStore::open(dir.path()).unwrap());
        let peer = PeerId::new("node_b").unwrap();
        let windows: Vec<u64> = (1..=16).map(|n| n * 10).collect();
        let handles: Vec<_> = windows
            .iter()
            .map(|&from_node_seq| {
                let store = store.clone();
                let peer = peer.clone();
                std::thread::spawn(move || {
                    store
                        .upsert_repair_request(RepairQueueEntry {
                            peer,
                            target_node_id: "node_author".to_string(),
                            from_node_seq,
                            next_attempt_ms: 100,
                            retry_count: 0,
                        })
                        .unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let due = store
            .list_due_repair_requests(peer.clone(), 100, 10)
            .unwrap();
        assert_eq!(due.len(), 1, "one request per (peer, author)");
        assert!(windows.contains(&due[0].from_node_seq));

        // A later window for another author does not displace the first one.
        store
            .upsert_repair_request(RepairQueueEntry {
                peer: peer.clone(),
                target_node_id: "node_other".to_string(),
                from_node_seq: 3,
                next_attempt_ms: 100,
                retry_count: 0,
            })
            .unwrap();
        assert_eq!(store.list_due_repair_requests(peer, 100, 10).unwrap().len(), 2);
    }

    #[test]
    fn pending_outbox_is_served_oldest_first_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        // A fixed key makes the op ids, and so the key order a rebuild must
        // not follow, the same on every run.
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let signer = Ed25519OperationSigner::new(
            hex::encode(signing_key.verifying_key().to_bytes()),
            signing_key,
        )
        .unwrap();
        let target = SyncTarget::new("node_b").unwrap();
        let ids: Vec<OperationId> = (0..6)
            .map(|n| {
                store
                    .append_operation(sample_operation(&signer, &format!("person_{n}")), &signer)
                    .unwrap()
                    .op_id
            })
            .collect();
        for id in &ids {
            store.put_in_outbox(target.clone(), *id).unwrap();
        }
        let listed = |store: &FjallSyncLedgerStore, limit| -> Vec<OperationId> {
            store
                .list_pending_outbox(target.clone(), limit)
                .unwrap()
                .into_iter()
                .map(|entry| entry.op_id)
                .collect()
        };
        assert_eq!(listed(&store, 4), ids[..4].to_vec(), "queue order, not key order");

        store.mark_acknowledged(target.clone(), ids[1]).unwrap();
        store.remove_outbox_entry(target.clone(), ids[2]).unwrap();
        let expected: Vec<OperationId> = [0, 3, 4, 5].iter().map(|&n| ids[n]).collect();
        assert_eq!(listed(&store, 10), expected);

        // Re-queueing an acknowledged op makes it pending again, in its chain
        // place, and a restart lists exactly what the process listed.
        store.put_in_outbox(target.clone(), ids[1]).unwrap();
        let chain: Vec<OperationId> = [0, 1, 3, 4, 5].iter().map(|&n| ids[n]).collect();
        assert_eq!(listed(&store, 10), chain);

        // Compaction leaves the pending row of the author's latest op without
        // its operation: an orphan, listed first (the push path reaps it) in
        // the process as after a restart.
        let compacted = store
            .append_operation(
                operation_in_partition(&signer, "addon/contacts/notes", "note_1"),
                &signer,
            )
            .unwrap()
            .op_id;
        store.put_in_outbox(target.clone(), compacted).unwrap();
        store
            .compact(CompactionPolicy {
                partition_id: PartitionId::new("addon/contacts/notes").unwrap(),
                keep_operations_after_sequence: Some(2),
            })
            .unwrap();
        let chain: Vec<OperationId> = std::iter::once(compacted).chain(chain).collect();
        assert_eq!(
            listed(&store, 1),
            vec![compacted],
            "the orphan kept its old place"
        );
        assert_eq!(listed(&store, 10), chain);

        drop(store);
        let reopened = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let mut by_key = chain.clone();
        by_key.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        assert_ne!(
            by_key, chain,
            "the fixture must tell key order from chain order"
        );
        assert_eq!(
            listed(&reopened, 10),
            chain,
            "the rebuilt queue follows the author's chain, not the keys"
        );
        assert!(reopened
            .list_pending_outbox(SyncTarget::new("node_c").unwrap(), 10)
            .unwrap()
            .is_empty());
    }

    /// Regression (round 5, item 4): the chain place of a new outbox row was
    /// read after the row was written, so a place that could not be read left
    /// a durable pending row the index never listed until a restart.
    #[test]
    fn an_outbox_row_whose_place_cannot_be_read_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let op_id = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap()
            .op_id;
        store
            .operations
            .insert(op_id.as_bytes(), vec![0xff])
            .unwrap();
        let target = SyncTarget::new("node_b").unwrap();
        assert!(store.put_in_outbox(target.clone(), op_id).is_err());
        assert!(
            store.get_outbox_entry(target, op_id).is_err(),
            "a pending row outside the index"
        );
    }

    #[test]
    fn unapplied_inbox_index_follows_every_state_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let source = PeerId::new("node_b").unwrap();
        // The wall clock stepped back between the writes: the HLC falls while
        // `node_seq` rises.
        let ids: Vec<OperationId> = (0..4)
            .map(|n| {
                let mut operation = sample_operation(&signer, &format!("person_{n}"));
                operation.hlc_timestamp.wall_time_ms -= n * 1_000;
                let append = store.append_operation(operation, &signer).unwrap();
                let operation = store.get_operation(append.op_id).unwrap();
                store
                    .put_verified_in_inbox(source.clone(), operation, &HexNodeIdOperationVerifier)
                    .unwrap();
                append.op_id
            })
            .collect();
        let pending = |store: &FjallSyncLedgerStore| -> Vec<OperationId> {
            store
                .list_unapplied_inbox(100)
                .unwrap()
                .into_iter()
                .map(|entry| entry.operation.op_id)
                .collect()
        };
        assert_eq!(pending(&store), ids);
        assert_eq!(store.list_unapplied_inbox(2).unwrap().len(), 2);

        store.mark_inbox_applied(source.clone(), ids[0]).unwrap();
        store
            .mark_inbox_conflicted(source.clone(), ids[1], "bad".into())
            .unwrap();
        store
            .mark_inbox_deferred(source.clone(), ids[2], "wait".into())
            .unwrap();
        assert_eq!(pending(&store), vec![ids[2], ids[3]], "a deferred entry stays pending");

        store
            .mark_inbox_ordering_exhausted(source.clone(), ids[2], "gap".into())
            .unwrap();
        assert_eq!(pending(&store), vec![ids[3]]);
        assert_eq!(store.pending.lock().exhausted.len(), 1);
        assert_eq!(store.reopen_ordering_exhausted().unwrap(), 1);
        assert_eq!(pending(&store), vec![ids[2], ids[3]]);
        assert!(store.pending.lock().exhausted.is_empty());
        assert_eq!(store.pending.lock().inbox.len(), 2);

        // A re-delivery resets a conflicted entry to a fresh retryable one.
        let redelivered = store.get_operation(ids[1]).unwrap();
        store
            .put_verified_in_inbox(source.clone(), redelivered, &HexNodeIdOperationVerifier)
            .unwrap();
        // The process and a restart list one order: queued late, both
        // entries still come before the later write of their author.
        assert_eq!(pending(&store), vec![ids[1], ids[2], ids[3]]);

        drop(store);
        let reopened = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert_eq!(
            pending(&reopened),
            vec![ids[1], ids[2], ids[3]],
            "one author's writes come back in node_seq order whatever their HLC"
        );
        let first_two: Vec<OperationId> = reopened
            .list_unapplied_inbox(2)
            .unwrap()
            .into_iter()
            .map(|entry| entry.operation.op_id)
            .collect();
        assert_eq!(first_two, vec![ids[1], ids[2]]);
    }

    #[test]
    fn snapshot_metadata_is_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let snapshot = SyncSnapshot {
            snapshot_id: SnapshotId::new("snap_1").unwrap(),
            partition_id: PartitionId::new("addon/contacts/persons").unwrap(),
            from_sequence: 1,
            up_to_sequence: 10,
            operation_count: 10,
            root_hash: [4; 32],
            state_hash: [6; 32],
            node_frontier: std::collections::BTreeMap::new(),
            last_operation_hash: Some([7; 32]),
            policy_epoch: 1,
            blob_kind: Some("sql_replay_v1".to_string()),
            blob_hash: Some([8; 32]),
            blob_size_bytes: 123,
            created_at_ms: 1_765_000_000_000,
            author_node_id: "node_1".to_string(),
            signature: vec![5; 64],
        };

        store.save_snapshot(snapshot).unwrap();
        let loaded = store
            .get_snapshot(
                PartitionId::new("addon/contacts/persons").unwrap(),
                10,
                SnapshotId::new("snap_1").unwrap(),
            )
            .unwrap();

        assert_eq!(loaded.root_hash, [4; 32]);
    }

    #[test]
    fn latest_snapshot_returns_newest_checkpoint_before_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let partition = PartitionId::new("addon/contacts/persons").unwrap();
        for sequence in [10, 20, 30] {
            store
                .save_snapshot(SyncSnapshot {
                    snapshot_id: SnapshotId::new(format!("snap_{sequence}")).unwrap(),
                    partition_id: partition.clone(),
                    from_sequence: 1,
                    up_to_sequence: sequence,
                    operation_count: sequence,
                    root_hash: [sequence as u8; 32],
                    state_hash: [sequence as u8; 32],
                    node_frontier: std::collections::BTreeMap::new(),
                    last_operation_hash: Some([sequence as u8; 32]),
                    policy_epoch: 1,
                    blob_kind: Some("sql_replay_v1".to_string()),
                    blob_hash: Some([sequence as u8; 32]),
                    blob_size_bytes: 123,
                    created_at_ms: 1_765_000_000_000 + sequence as i64,
                    author_node_id: "node_1".to_string(),
                    signature: vec![5; 64],
                })
                .unwrap();
        }

        let latest = store
            .latest_snapshot(partition.clone(), Some(25))
            .unwrap()
            .unwrap();
        assert_eq!(latest.up_to_sequence, 20);

        let latest = store.latest_snapshot(partition, None).unwrap().unwrap();
        assert_eq!(latest.up_to_sequence, 30);
    }

    #[test]
    fn reset_core_partitions_clears_only_core_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();

        let core_partition = "core/org/org-default/flows";
        let addon_partition = "addon/contacts/persons";
        let kv_partition = "kv/org-default/memory";

        let core_append = store
            .append_operation(
                operation_in_partition(&signer, core_partition, "flow_1"),
                &signer,
            )
            .unwrap();
        store
            .append_operation(
                operation_in_partition(&signer, core_partition, "flow_2"),
                &signer,
            )
            .unwrap();
        let addon_append = store
            .append_operation(
                operation_in_partition(&signer, addon_partition, "person_1"),
                &signer,
            )
            .unwrap();
        let kv_append = store
            .append_operation(
                operation_in_partition(&signer, kv_partition, "key_1"),
                &signer,
            )
            .unwrap();

        // Populate outbox / inbox for both core and non-core.
        let target = SyncTarget::new("node_b").unwrap();
        store
            .put_in_outbox(target.clone(), core_append.op_id)
            .unwrap();
        store.put_in_outbox(target, addon_append.op_id).unwrap();

        let source = PeerId::new("node_c").unwrap();
        let core_op = store.get_operation(core_append.op_id).unwrap();
        let addon_op = store.get_operation(addon_append.op_id).unwrap();
        store
            .put_verified_in_inbox(source.clone(), core_op, &HexNodeIdOperationVerifier)
            .unwrap();
        store
            .put_verified_in_inbox(source.clone(), addon_op, &HexNodeIdOperationVerifier)
            .unwrap();

        let local_node = signer.node_id().to_string();
        let head_before = store.get_node_head(&local_node).unwrap().unwrap();

        store.reset_core_partitions().unwrap();

        // Core operations gone, addon + kv intact.
        assert!(store
            .get_operations(OperationQuery {
                partition_id: PartitionId::new(core_partition).unwrap(),
                limit: None,
            })
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .get_operations(OperationQuery {
                    partition_id: PartitionId::new(addon_partition).unwrap(),
                    limit: None,
                })
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .get_operations(OperationQuery {
                    partition_id: PartitionId::new(kv_partition).unwrap(),
                    limit: None,
                })
                .unwrap()
                .len(),
            1
        );

        // Content store for core is gone; addon/kv still resolvable.
        assert!(store.get_operation(core_append.op_id).is_err());
        assert!(store.get_operation(addon_append.op_id).is_ok());
        assert!(store.get_operation(kv_append.op_id).is_ok());

        // The local node head spans every partition the node ever wrote, so a
        // per-partition reset must NOT touch it: the single writer keeps minting a
        // monotonic node_seq across the reset.
        assert_eq!(store.get_node_head(&local_node).unwrap(), Some(head_before));

        // Outbox: core entry removed, addon entry kept.
        assert!(store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), core_append.op_id)
            .is_err());
        assert!(store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), addon_append.op_id)
            .is_ok());

        // Inbox: only the addon-partition entry survives.
        let inbox = store.list_unapplied_inbox(10).unwrap();
        assert_eq!(inbox.len(), 1);
        assert_eq!(
            inbox[0].operation.body.partition_id.as_str(),
            addon_partition
        );
    }

    #[test]
    fn reset_core_partitions_preserves_orphaned_outbox() {
        // An orphaned outbox row (operation compacted away) carries no partition,
        // so a core reset cannot know whether it belonged to core or to addon/kv.
        // It must therefore leave every orphan untouched and only remove entries
        // pointing at the live core operations it is actually resetting.
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();

        let core_partition = "core/org/org-default/flows";
        let addon_partition = "addon/contacts/persons";
        let kv_partition = "kv/org-default/memory";

        // core/flows gets two ops (sequences 1 and 2). Compaction below keeps
        // only sequence 2, so the sequence-1 op becomes the core orphan and the
        // sequence-2 op stays live.
        let core_orphan = store
            .append_operation(
                operation_in_partition(&signer, core_partition, "flow_orphan"),
                &signer,
            )
            .unwrap();
        let core_live = store
            .append_operation(
                operation_in_partition(&signer, core_partition, "flow_keep"),
                &signer,
            )
            .unwrap();
        let addon_orphan = store
            .append_operation(
                operation_in_partition(&signer, addon_partition, "person_orphan"),
                &signer,
            )
            .unwrap();
        let kv_append = store
            .append_operation(
                operation_in_partition(&signer, kv_partition, "key_1"),
                &signer,
            )
            .unwrap();

        let target = SyncTarget::new("node_b").unwrap();
        store
            .put_in_outbox(target.clone(), core_live.op_id)
            .unwrap();
        store
            .put_in_outbox(target.clone(), core_orphan.op_id)
            .unwrap();
        store
            .put_in_outbox(target.clone(), addon_orphan.op_id)
            .unwrap();
        store
            .put_in_outbox(target.clone(), kv_append.op_id)
            .unwrap();

        // Compact away the sequence-1 core op and the lone addon op (keeping
        // their outbox rows), turning both into orphans whose source partition is
        // unknowable from the outbox alone.
        store
            .compact(CompactionPolicy {
                partition_id: PartitionId::new(core_partition).unwrap(),
                keep_operations_after_sequence: Some(2),
            })
            .unwrap();
        store
            .compact(CompactionPolicy {
                partition_id: PartitionId::new(addon_partition).unwrap(),
                keep_operations_after_sequence: Some(2),
            })
            .unwrap();
        assert!(store.get_operation(core_orphan.op_id).is_err());
        assert!(store.get_operation(addon_orphan.op_id).is_err());
        assert!(store.get_operation(core_live.op_id).is_ok());

        store.reset_core_partitions().unwrap();

        // (i) Outbox entry for the live core operation being reset is removed.
        assert!(store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), core_live.op_id)
            .is_err());
        // (ii) Orphaned outbox entries survive the reset, whether their now-gone
        // operation was core OR addon - reset never deletes orphans.
        assert!(store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), core_orphan.op_id)
            .is_ok());
        assert!(store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), addon_orphan.op_id)
            .is_ok());
        // The live kv entry is untouched as well.
        assert!(store
            .get_outbox_entry(SyncTarget::new("node_b").unwrap(), kv_append.op_id)
            .is_ok());
    }

    #[test]
    fn epoch_defaults_to_genesis_and_persists_bump() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();

        let genesis = store.current_epoch().unwrap();
        assert_eq!(genesis.counter, 0);
        assert!(genesis.origin_node.is_empty());

        let bumped = store.bump_epoch("node_a").unwrap();
        assert_eq!(bumped.counter, 1);
        assert_eq!(bumped.origin_node, "node_a");
        drop(store);

        let reopened = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert_eq!(reopened.current_epoch().unwrap(), bumped);
    }

    #[test]
    fn inbox_rejects_operation_from_other_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        // Local node advances past genesis, so a genesis-epoch operation from a
        // peer must be rejected as belonging to a stale baseline.
        store.bump_epoch("node_local").unwrap();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let operation = store.get_operation(append.op_id).unwrap();

        let result = store.put_verified_in_inbox(
            PeerId::new("node_b").unwrap(),
            operation,
            &HexNodeIdOperationVerifier,
        );

        assert!(matches!(result, Err(SyncLedgerError::EpochMismatch { .. })));
    }

    #[test]
    fn environment_defaults_to_prod_and_persists_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();

        assert_eq!(store.current_environment().unwrap(), NodeEnvironment::Prod);

        store.set_environment(NodeEnvironment::Test).unwrap();
        assert_eq!(store.current_environment().unwrap(), NodeEnvironment::Test);
        drop(store);

        let reopened = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert_eq!(
            reopened.current_environment().unwrap(),
            NodeEnvironment::Test
        );
    }

    /// ROADMAP Z12 hard guarantee: an operation from a peer declaring a
    /// DIFFERENT environment is rejected at admission, independently of
    /// epoch - same epoch, different environment must still be fenced.
    #[test]
    fn inbox_rejects_operation_from_other_environment() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        store.set_environment(NodeEnvironment::Test).unwrap();

        let mut op = sample_operation(&signer, "person_1");
        op.environment = NodeEnvironment::Prod;
        let append = store.append_operation(op, &signer).unwrap();
        let operation = store.get_operation(append.op_id).unwrap();

        let result = store.put_verified_in_inbox(
            PeerId::new("node_b").unwrap(),
            operation,
            &HexNodeIdOperationVerifier,
        );

        assert!(matches!(
            result,
            Err(SyncLedgerError::EnvironmentMismatch { .. })
        ));
    }

    /// ROADMAP Z12, N6(d) delta-review regression: a cross-environment
    /// operation carrying a HIGHER epoch than local must still be rejected as
    /// `EnvironmentMismatch`, never `EpochMismatch` - the environment check
    /// runs FIRST (P1-4), so this never reaches `note_epoch_mismatch` /
    /// `spawn_epoch_reconcile_adopts`, which would otherwise pull a full
    /// cross-environment baseline from the sender to "reconcile" the epoch.
    #[test]
    fn inbox_rejects_cross_environment_operation_with_higher_epoch_as_environment_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        // Local stays on genesis epoch/Prod; the incoming op both mismatches
        // environment AND claims an epoch the local store would otherwise
        // treat as "the remote epoch wins, adopt from this peer".
        assert_eq!(store.current_epoch().unwrap().counter, 0);
        assert_eq!(store.current_environment().unwrap(), NodeEnvironment::Prod);

        let mut op = sample_operation(&signer, "person_1");
        op.environment = NodeEnvironment::Test;
        op.epoch = BaselineEpoch {
            counter: 5,
            origin_node: "node_b".to_string(),
        };
        let append = store.append_operation(op, &signer).unwrap();
        let operation = store.get_operation(append.op_id).unwrap();

        let result = store.put_verified_in_inbox(
            PeerId::new("node_b").unwrap(),
            operation,
            &HexNodeIdOperationVerifier,
        );

        match result {
            Err(SyncLedgerError::EnvironmentMismatch { expected, actual }) => {
                assert_eq!(expected, NodeEnvironment::Prod);
                assert_eq!(actual, NodeEnvironment::Test);
            }
            other => panic!("expected EnvironmentMismatch, got {other:?}"),
        }
    }

    /// Same-environment sync must go through unimpeded - the fence rejects
    /// only a MISMATCH, not every foreign operation.
    #[test]
    fn inbox_accepts_operation_from_same_environment() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        store.set_environment(NodeEnvironment::Test).unwrap();

        let mut op = sample_operation(&signer, "person_1");
        op.environment = NodeEnvironment::Test;
        let append = store.append_operation(op, &signer).unwrap();
        let operation = store.get_operation(append.op_id).unwrap();

        let result = store.put_verified_in_inbox(
            PeerId::new("node_b").unwrap(),
            operation,
            &HexNodeIdOperationVerifier,
        );

        assert!(result.is_ok());
    }

    /// ROADMAP Z12, P1-2 coordination decision: upgrading an EXISTING
    /// all-Prod mesh must not break sync. Neither side here ever calls
    /// `set_environment` - both the local store and the peer's operation
    /// decode to `NodeEnvironment::default()` (Prod), exactly what a
    /// pre-Z12 node and a pre-Z12-minted operation look like after a binary
    /// upgrade with no admin action taken yet. Admission must succeed.
    #[test]
    fn inbox_accepts_pre_z12_default_environment_across_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert_eq!(store.current_environment().unwrap(), NodeEnvironment::Prod);
        let signer = signer();

        // No explicit `environment` assignment - relies on `sample_operation`'s
        // own `NodeEnvironment::default()`, the same value a pre-Z12 wire
        // operation decodes to via `SyncOperationBody`'s `#[serde(default)]`.
        let op = sample_operation(&signer, "person_1");
        assert_eq!(op.environment, NodeEnvironment::Prod);
        let append = store.append_operation(op, &signer).unwrap();
        let operation = store.get_operation(append.op_id).unwrap();

        let result = store.put_verified_in_inbox(
            PeerId::new("node_b").unwrap(),
            operation,
            &HexNodeIdOperationVerifier,
        );

        assert!(
            result.is_ok(),
            "an existing Prod-Prod mesh must keep syncing across the v25->v26 upgrade"
        );
    }

    #[test]
    fn hlc_state_round_trips_through_meta() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert!(store.current_hlc().unwrap().is_none());

        let ts = HybridLogicalTimestamp {
            wall_time_ms: 1_765_000_000_123,
            logical: 9,
            node_id: "node_a".to_string(),
        };
        store.save_hlc(&ts).unwrap();
        drop(store);

        let reopened = FjallSyncLedgerStore::open(dir.path()).unwrap();
        assert_eq!(reopened.current_hlc().unwrap(), Some(ts));
    }

    #[test]
    fn remove_outbox_entry_drops_single_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = FjallSyncLedgerStore::open(dir.path()).unwrap();
        let signer = signer();
        let append = store
            .append_operation(sample_operation(&signer, "person_1"), &signer)
            .unwrap();
        let target = SyncTarget::new("node_b").unwrap();
        store.put_in_outbox(target.clone(), append.op_id).unwrap();

        store
            .remove_outbox_entry(target.clone(), append.op_id)
            .unwrap();

        assert!(store
            .get_outbox_entry(target.clone(), append.op_id)
            .is_err());
        // Removing an absent key is a no-op, not an error.
        store.remove_outbox_entry(target, append.op_id).unwrap();
    }
}
