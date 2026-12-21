// =============================================================================
// File: collab/room.rs - one open document: its `yrs::Doc` (UTF-16 offsets,
//       P0 K1), participants, the room's write queue, updates held for
//       missing predecessors, presence and the size gauge. Every method runs
//       under the room's lock and returns `Effects` (frames for connections,
//       a flush to run, handles closed) that the service carries out after
//       the lock is released, so no database call or socket write ever
//       happens inside it. A keystroke is applied and fanned out here
//       without touching the addon or the database; it is written by the
//       room's next batch (100 ms with a live peer, otherwise 300 ms, or at
//       64 KiB), which keeps the order updates were applied in, whoever
//       wrote them: an edit is never stored before one it builds on. A
//       write without a client commits only on the document revision it
//       was computed on, with nothing queued or held; while it is stored,
//       client updates wait and are applied after it, in arrival order.
// Example: let fx = room.client_update(&handle, seq, data, epoch, Instant::now());
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tentaflow_sdk_spec::protocol::collab::COLLAB_NOTE_MAX_BYTES;
use tentaflow_sdk_spec::{
    CollabAccess, CollabCloseReason, CollabFrame, CollabOpenRefusal, CollabTaskError, Hash32,
};
use yrs::updates::decoder::Decode;
use yrs::{Doc, ReadTxn, StateVector, Transact, Update};

use super::handles::{Handle, CONFIRM_DEADLINE, SYNC_MAX_BYTES};
use super::presence::{Presence, PresenceIdentity};
use super::store::{CreateRow, LoadedDoc, NewRow, UpdateKind};
use super::validate::{self, Refusal, MAX_HELD_BYTES};
use super::{CollabError, CollabStoreDecl, RoomKey};
use crate::addon::storage_sql_exec::StorageSqlError;

/// The room's batch is written this long after its first unsaved update...
pub const BATCH_DELAY: Duration = Duration::from_millis(300);
/// ...or as soon as it holds this many bytes.
pub const BATCH_MAX_BYTES: usize = 64 * 1024;
/// One stored update row at most: a replicated operation carries it with
/// its base64 framing within the ledger's operation limit.
pub const ROW_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Markdown bytes one update byte may add at most, for the size gauge's
/// bound; the bound only decides when the size is measured exactly.
const GROWTH: usize = 16;
/// Markdown bytes any one update may add on top of [`GROWTH`] (block
/// prefixes of deep nesting).
const PER_UPDATE: usize = 1024;
/// A full note stops being full once it is this far below the limit.
const FULL_HYSTERESIS: usize = 64 * 1024;
/// Merged state is saved at most this often while the room works.
pub const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(5);
/// A room without participants is released after this long.
pub const ROOM_IDLE_RELEASE: Duration = Duration::from_secs(5 * 60);
/// Bytes of one sync piece sent to a joining browser: well below the
/// unfinished-message budget of a receiver (`COLLAB_PART_PENDING_MAX_BYTES`).
pub const SYNC_PIECE_BYTES: usize = 1024 * 1024;

/// Participants of one room.
pub const MAX_HANDLES_PER_ROOM: usize = 64;
/// Retries of a batch whose write ran past the store's execution budget or
/// failed with an unclassified error, counted together. An outage (a busy or
/// full store) passes, so it is retried without a bound; these mostly repeat,
/// and retried forever the batch holds every later edit of the room behind it.
pub const MAX_BATCH_FAILURE_RETRIES: u32 = 3;

/// A participant of a room. Rooms on other nodes join in N4b.
#[derive(Debug, Clone)]
pub enum Participant {
    Local(Arc<Handle>),
}

impl Participant {
    fn handle(&self) -> &Arc<Handle> {
        match self {
            Participant::Local(handle) => handle,
        }
    }
}

/// What a room operation asks the service to do once the lock is released.
#[derive(Default)]
pub struct Effects {
    /// Frames for connections, in order.
    pub frames: Vec<(u64, CollabFrame)>,
    /// Bulk frames a connection takes all or none (the pieces of a sync or
    /// of one large Core write), after `frames`.
    pub batches: Vec<(u64, Vec<CollabFrame>)>,
    /// The room's batch is written now...
    pub flush_now: bool,
    /// ...or after [`Room::batch_delay`].
    pub flush_later: bool,
    /// Handles the room closed; the service drops them from its registry.
    pub closed: Vec<u64>,
    /// The room must be rebuilt from the store (held updates over budget).
    pub reload: bool,
    /// The document changed: its materialization is due once the room idles.
    pub materialize: bool,
    /// The first edit of a draft created its parent row; the addon hears
    /// it with this author ([`tentaflow_sdk_spec::COLLAB_CREATED_EVENT`]).
    pub created: Option<String>,
    /// A dictation transcript was written by this speaker
    /// ([`tentaflow_sdk_spec::COLLAB_DICTATED_EVENT`]).
    pub dictated: Option<String>,
    /// Browser handles closed before their publication, as (connection,
    /// request id, handle): no `Closed` goes out, the service answers their
    /// `Open` with `OpenRefused` instead.
    pub unpublished: Vec<(u64, u32, u64)>,
    /// `Hello` (and state) of handles the room greets, queued by the service
    /// under each handle's gate: a handle closed meanwhile gets nothing
    /// after its `Closed`.
    pub greetings: Vec<(Arc<Handle>, Vec<CollabFrame>)>,
    /// The batch went back to the front of the queue and is written again
    /// after a pause. Set only by [`Room::finish_batch`], whose caller
    /// schedules that write; never merged.
    pub retry: bool,
}

impl Effects {
    fn send(&mut self, handle: &Handle, frame: CollabFrame) {
        self.frames.push((handle.connection_id, frame));
    }

    fn close(&mut self, handle: &Handle, reason: CollabCloseReason) {
        if handle.close() {
            if let (true, super::handles::Origin::Browser { request_id, .. }) =
                (handle.is_unpublished_browser(), &handle.origin)
            {
                self.unpublished
                    .push((handle.connection_id, *request_id, handle.id));
            } else {
                self.send(
                    handle,
                    CollabFrame::Closed {
                        handle: handle.id,
                        reason,
                    },
                );
            }
            self.closed.push(handle.id);
        }
    }

    fn greet(&mut self, handle: &Arc<Handle>, frames: Vec<CollabFrame>) {
        self.greetings.push((handle.clone(), frames));
    }

    pub fn merge(&mut self, other: Effects) {
        self.frames.extend(other.frames);
        self.batches.extend(other.batches);
        self.flush_now |= other.flush_now;
        self.flush_later |= other.flush_later;
        self.closed.extend(other.closed);
        self.reload |= other.reload;
        self.materialize |= other.materialize;
        if other.created.is_some() {
            self.created = other.created;
        }
        if other.dictated.is_some() {
            self.dictated = other.dictated;
        }
        self.unpublished.extend(other.unpublished);
        self.greetings.extend(other.greetings);
    }

    /// Merges the effects of a later write of the same queue. Only that write
    /// knows what is still queued: a flush an earlier one asked for would run
    /// beside the retry of a later one that failed.
    pub fn merge_write(&mut self, later: Effects) {
        self.flush_now = false;
        self.flush_later = false;
        self.merge(later);
    }
}

/// An accepted update not yet stored, in the order it was applied.
struct Queued {
    author: String,
    handle: u64,
    authority: Option<Arc<super::authority::Grant>>,
    seq: u64,
    data: Vec<u8>,
}

/// A client update that arrived while a write without a client was being
/// committed: applied once that write is, in arrival order.
struct Deferred {
    handle: Arc<Handle>,
    seq: u64,
    data: Vec<u8>,
    epoch: u64,
    now: Instant,
}

/// Consecutive queued updates of one author, the rows stored for them.
pub struct Run {
    pub author: String,
    pub rows: Vec<NewRow>,
    pub row_ids: Vec<String>,
}

/// The room's queue taken out for writing, in one transaction.
pub struct Batch {
    pub runs: Vec<Run>,
    items: Vec<Queued>,
    /// A retried batch taken without the updates queued behind it.
    pub left_queued: bool,
}

impl Batch {
    /// Validate each authorizing session once per batch, outside the room lock.
    pub(super) fn authorization_epoch(
        &self,
        key: &RoomKey,
        decl: &CollabStoreDecl,
    ) -> Result<Option<u64>, CollabError> {
        let mut checked = HashSet::new();
        let mut epoch = None;
        for item in &self.items {
            if !checked.insert(item.handle) {
                continue;
            }
            if let Some(current) =
                super::store::write_epoch(key, decl, &item.author, item.authority.as_deref())?
            {
                if epoch
                    .replace(current)
                    .is_some_and(|earlier| earlier != current)
                {
                    return Err(CollabError::Busy);
                }
            }
        }
        Ok(epoch)
    }
}

/// Size of the document as the note limit counts it and as a sync carries
/// it, exact at the last measurement, and what was added since.
#[derive(Default)]
struct Gauge {
    /// Title and canonical markdown bytes.
    note: usize,
    /// Encoded state bytes.
    state: usize,
    /// Update bytes applied since, and how many updates.
    grown: usize,
    updates: usize,
    /// The note is at its size limit (a write was refused for it).
    full: bool,
    /// The addon's view does not hold the document's current text.
    unindexed: bool,
}

impl Gauge {
    /// Whether an update of `bytes` may take the document past a limit; only
    /// then is it measured exactly.
    fn may_exceed(&self, bytes: usize) -> bool {
        let grown = self.grown + bytes;
        let updates = self.updates + 1;
        self.note + GROWTH * grown + PER_UPDATE * updates > COLLAB_NOTE_MAX_BYTES
            || self.state + grown + PER_UPDATE * updates > SYNC_MAX_BYTES
    }

    fn grow(&mut self, bytes: usize) {
        self.grown += bytes;
        self.updates += 1;
    }

    /// Takes an exact measurement; `true` when `full` changed.
    fn measured(&mut self, size: NoteSize) -> bool {
        self.note = size.note;
        self.state = size.state;
        self.grown = 0;
        self.updates = 0;
        let full = if size.over() {
            true
        } else if size.note + FULL_HYSTERESIS <= COLLAB_NOTE_MAX_BYTES {
            false
        } else {
            self.full
        };
        std::mem::replace(&mut self.full, full) != full
    }
}

/// Exact size of a document.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoteSize {
    pub note: usize,
    pub state: usize,
}

impl NoteSize {
    /// Past the note limit or past what a sync carries.
    pub fn over(&self) -> bool {
        self.note > COLLAB_NOTE_MAX_BYTES || self.state > SYNC_MAX_BYTES
    }

    /// Measures a document.
    pub fn of(doc: &Doc) -> Result<Self, CollabError> {
        let txn = doc.transact();
        let (title, body) =
            tentaflow_richdoc::from_ydoc(&txn).map_err(|_| CollabError::Unreadable)?;
        Ok(Self {
            note: title.len() + tentaflow_richdoc::serialize(&body).len(),
            state: txn.encode_state_as_update_v1(&StateVector::default()).len(),
        })
    }
}

/// A stored write without a client, for [`Room::end_commit`].
pub struct OwnWrite<'a> {
    pub data: &'a [u8],
    pub row_ids: Vec<String>,
    pub pieces: Vec<Vec<u8>>,
    pub size: NoteSize,
    /// The write records a version of the document it leaves.
    pub version: bool,
}

/// The document as it is now, for a write without a client.
pub struct Snapshot {
    pub state: Vec<u8>,
    pub state_vector: StateVector,
    /// The document's revision, for [`Room::begin_commit`].
    pub revision: u64,
    /// The room's rebuild generation, read with the state.
    pub epoch: u64,
}

/// When [`Room::version_point`] gives a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionDue {
    /// This node edited the document and it is idle: no participant, or no
    /// edit for [`super::versions::VERSION_IDLE`].
    Idle,
    /// This node edited the document since its last version.
    Edited,
    /// Whatever happened since (a version named by a user).
    Always,
}

/// What maintenance found due in a room.
#[derive(Default)]
pub struct Due {
    pub save: Option<(Vec<u8>, i64, u32)>,
    pub release: bool,
}

struct RoomInner {
    doc: Option<Doc>,
    /// Counts every change of `doc`. A deletion leaves the state vector as
    /// it was, so only this tells that the document changed.
    revision: u64,
    /// The document's rebuild generation: raised every time the store
    /// refuses a batch the room had applied, and stored before any `Hello`
    /// carries it. A `Join` or an update made on a copy of another
    /// generation never merges into the document, since the copy may hold
    /// what was refused.
    epoch: u64,
    /// `epoch` is not in the store yet: the room greets nobody and is not
    /// released idle until it is.
    epoch_unsaved: bool,
    /// The instance's crash counter (`store::arm_running`): the high half of
    /// the generation on the wire ([`RoomInner::wire_epoch`]).
    crash_gen: u64,
    /// The room was released: it is out of the service's map, and a handle
    /// opening meanwhile takes the next room of the key.
    retired: bool,
    /// The room is being released: it takes no more updates, so what its
    /// last write found unsaved is final.
    sealed: bool,
    /// The document generation reached its 32-bit limit: the room drops its
    /// document, is never loaded again nor released in this process, and
    /// counts as unsaved, so the in-use mark stays at shutdown and the next
    /// process starts at a new crash generation.
    exhausted: bool,
    /// Raised whenever the document is dropped: a load read before that is
    /// stale and is not installed ([`Room::install`]).
    load_token: u64,
    upto_rowid: i64,
    participants: Vec<Participant>,
    /// Handles registered but not yet confirmed against the addon's current
    /// access (`hooks::confirm_handle`): they get no `Hello`, no content and
    /// no fan-out until [`Room::activate`] moves them to `participants`.
    pending: Vec<Arc<Handle>>,
    queue: Vec<Queued>,
    queue_bytes: usize,
    /// Updates of other authors that were queued behind a batch the store
    /// refused for good: they were applied to a document holding the refused
    /// content, so none is written or confirmed until the document rebuilt
    /// from the store shows it integrates without it ([`recheck_queue`]).
    recheck: Vec<Queued>,
    /// A batch was taken and is being written.
    flushing: bool,
    /// Failed writes of the queue's head that are retried only
    /// [`MAX_BATCH_FAILURE_RETRIES`] times.
    batch_failures: u32,
    /// Separate from failures that can make a batch permanently invalid.
    unavailable_retries: u8,
    /// Updates at the head of `queue` that a failed write put back. The next
    /// batch is exactly them: an update queued meanwhile gets attempts of its
    /// own and is never dropped with a batch it was not part of.
    retrying: usize,
    held: Vec<Queued>,
    held_bytes: usize,
    /// A write without a client is being stored: the document stays as the
    /// write was computed on until it is applied.
    committing: bool,
    deferred: Vec<Deferred>,
    presence: Presence,
    live_peers: HashMap<String, u64>,
    create_row: Option<CreateRow>,
    /// The user whose open brought `create_row`, while it is pending.
    draft_owner: Option<String>,
    /// Rows this room wrote since its last catch-up: re-reading them
    /// changes nothing and they were fanned out already.
    own_rows: HashSet<String>,
    state_dirty: bool,
    last_save: Instant,
    last_activity: Instant,
    gauge: Gauge,
    /// This node changed the document (an editor or a write) since its last
    /// version: a version is due once the room idles.
    edited: bool,
    /// When this node last changed the document.
    last_edit: Instant,
    /// The dictating user of a transcript that reached a draft before its
    /// parent row existed; `collab.dictated` follows its creation.
    dictated: Option<String>,
}

/// The document generation is the low half of the wire generation.
const MAX_DOC_EPOCH: u64 = 0xFFFF_FFFF;

/// What [`Room::install`] did with a loaded document.
pub enum Installed {
    /// Installed; the participants were greeted.
    Done(Effects),
    /// Nothing to do: loaded meanwhile, or released.
    Skipped,
    /// Read before the document was dropped again: load once more.
    Stale,
    /// Updates applied before the rebuild are not stored yet: the document
    /// is loaded once they are (a stored batch makes earlier reads stale).
    Waiting,
    /// The room's generation is not stored or is exhausted: nobody may be
    /// greeted with it.
    Refused,
}

impl RoomInner {
    /// Handles counted against [`MAX_HANDLES_PER_ROOM`]: the participants
    /// and every pending handle except a browser one not yet published,
    /// which is counted when it is published.
    fn counted_handles(&self) -> usize {
        self.participants.len()
            + self
                .pending
                .iter()
                .filter(|h| !h.is_unpublished_browser())
                .count()
    }

    /// The generation on the wire: the instance's crash counter in the high
    /// 32 bits, the document's generation in the low 32, so a crash moves
    /// every document of the instance to a new one, opened or not.
    fn wire_epoch(&self) -> u64 {
        (self.crash_gen << 32) | (self.epoch & 0xFFFF_FFFF)
    }
}

/// One open document.
pub struct Room {
    pub key: RoomKey,
    pub decl: Arc<CollabStoreDecl>,
    inner: Mutex<RoomInner>,
    loading: AtomicBool,
    /// Held by every write to the store (a batch, a write without a client,
    /// a draft's first attachment): one at a time per room, in order, and
    /// the draft's parent row is inserted by one of them only.
    first_write: Mutex<()>,
}

impl Room {
    pub fn new(key: RoomKey, decl: Arc<CollabStoreDecl>) -> Self {
        let now = Instant::now();
        Self {
            key,
            decl,
            inner: Mutex::new(RoomInner {
                doc: None,
                revision: 0,
                epoch: 0,
                epoch_unsaved: false,
                crash_gen: 0,
                retired: false,
                sealed: false,
                exhausted: false,
                load_token: 0,
                upto_rowid: 0,
                participants: Vec::new(),
                pending: Vec::new(),
                queue: Vec::new(),
                queue_bytes: 0,
                recheck: Vec::new(),
                flushing: false,
                batch_failures: 0,
                unavailable_retries: 0,
                retrying: 0,
                held: Vec::new(),
                held_bytes: 0,
                committing: false,
                deferred: Vec::new(),
                presence: Presence::default(),
                live_peers: HashMap::new(),
                create_row: None,
                draft_owner: None,
                own_rows: HashSet::new(),
                state_dirty: false,
                last_save: now,
                last_activity: now,
                gauge: Gauge::default(),
                edited: false,
                last_edit: now,
                dictated: None,
            }),
            loading: AtomicBool::new(false),
            first_write: Mutex::new(()),
        }
    }

    /// The draft's parent-row statement while the document is not stored.
    pub fn pending_create_row(&self) -> Option<CreateRow> {
        self.inner.lock().create_row.clone()
    }

    /// Marks the draft stored; `true` for the call that did.
    pub fn mark_created(&self) -> bool {
        let mut inner = self.inner.lock();
        inner.draft_owner = None;
        inner.create_row.take().is_some()
    }

    /// Keeps `author` of a dictation while the document is a draft without
    /// its parent row; `false` when the row exists and the event may go now.
    pub fn hold_dictated(&self, author: String) -> bool {
        let mut inner = self.inner.lock();
        if inner.create_row.is_none() {
            return false;
        }
        inner.dictated = Some(author);
        true
    }

    /// The dictation held for the draft that has just been created.
    pub fn take_dictated(&self) -> Option<String> {
        self.inner.lock().dictated.take()
    }

    /// The user who opened the draft while it is not stored.
    pub fn draft_owner(&self) -> Option<String> {
        self.inner.lock().draft_owner.clone()
    }

    /// Serializes the room's writes to the store. Never held while effects
    /// are carried out: a flush they start takes it again.
    pub fn first_write_lock(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.first_write.lock()
    }

    pub fn is_loaded(&self) -> bool {
        self.inner.lock().doc.is_some()
    }

    /// `true` for the caller that should start loading the room.
    pub fn claim_load(&self) -> bool {
        !self.loading.swap(true, Ordering::AcqRel)
    }

    pub fn load_failed(&self) {
        self.loading.store(false, Ordering::Release);
    }

    pub fn participant_count(&self) -> usize {
        let inner = self.inner.lock();
        inner.participants.len() + inner.pending.len()
    }

    /// The token a load takes before it reads the store.
    pub fn load_token(&self) -> u64 {
        self.inner.lock().load_token
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire)
    }

    /// Installs a document loaded under `token` and greets every
    /// participant waiting for it. A participant whose client id the
    /// document already holds (a 2^-53 collision with another node's
    /// client) is closed. Called under `first_write_lock`, so no batch
    /// finishes between the caller storing the generation and this install.
    /// `fresh`: client ids the service issued (by handle id) for the
    /// participants that need a new one. A handle takes its id only here,
    /// with the `Hello` that carries it; an install that greets nobody
    /// leaves every handle waiting for its id.
    pub fn install(
        &self,
        loaded: LoadedDoc,
        token: u64,
        size: NoteSize,
        fresh: &HashMap<u64, u64>,
    ) -> Installed {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        let outcome = if inner.doc.is_some() || inner.retired {
            // Loaded meanwhile by a write without a client, which greeted
            // the participants already, or released while it loaded.
            Some(Installed::Skipped)
        } else if inner.exhausted || inner.epoch_unsaved {
            Some(Installed::Refused)
        } else if !inner.queue.is_empty() {
            // A rebuild dropped the document while updates applied to it
            // were queued: a document read without them would lose them.
            Some(Installed::Waiting)
        } else if inner.load_token != token {
            Some(Installed::Stale)
        } else {
            None
        };
        if let Some(outcome) = outcome {
            drop(inner);
            self.loading.store(false, Ordering::Release);
            return outcome;
        }
        // A first update written by the read is marked pending: the view
        // follows the document now that it is in.
        fx.materialize |= loaded.initial_written;
        inner.doc = Some(loaded.doc);
        inner.revision += 1;
        // The room raised it after a refusal; the service stored it before
        // this install, or the store already holds a later one.
        if loaded.epoch >= inner.epoch {
            inner.epoch = loaded.epoch;
            inner.epoch_unsaved = false;
        }
        inner.upto_rowid = loaded.upto_rowid;
        inner.state_dirty |= loaded.state_stale;
        inner.gauge.measured(size);
        // Taken before the kept-back updates go in: their authors' client
        // ids are this room's, not another node's.
        let sv = inner
            .doc
            .as_ref()
            .expect("installed above")
            .transact()
            .state_vector();
        recheck_queue(&mut inner, &mut fx);
        let participants = inner.participants.clone();
        let epoch = inner.wire_epoch();
        let doc = inner.doc.as_ref().expect("installed above");
        for participant in &participants {
            let handle = participant.handle();
            // A client id the store holds is a collision only when this
            // room never stored an update of the handle under it. A handle
            // the service could not give a new id (the id could not be
            // registered) is closed: its tab rebuilds its copy and must not
            // go on under the old one.
            if handle.needs_client() {
                match fresh.get(&handle.id) {
                    Some(&id) => handle.renew_client(id),
                    None => {
                        fx.close(handle, CollabCloseReason::Expired);
                        continue;
                    }
                }
            }
            if !handle.has_stored() && sv.contains_client(&yrs::ClientID::new(handle.client_id())) {
                fx.close(handle, CollabCloseReason::Invalid);
            } else {
                let mut frames = vec![hello(doc, &inner.gauge, epoch, handle)];
                frames.extend(doc_state(&inner.gauge, handle));
                fx.greet(handle, frames);
            }
        }
        inner
            .participants
            .retain(|p| !fx.closed.contains(&p.handle().id));
        drop(inner);
        self.loading.store(false, Ordering::Release);
        Installed::Done(fx)
    }

    /// Registers a handle as pending: nothing of the document reaches it
    /// until [`Self::activate`].
    /// A pending browser handle does not count against the room's cap: it is
    /// counted when it is published ([`Self::publish_browser`]). A newer
    /// `create_row` of the user whose draft is pending replaces the one
    /// waiting (the later open carries what the user chose last, such as a
    /// folder); called under `first_write_lock`, so the row is not being
    /// created meanwhile.
    pub fn add_handle(
        &self,
        handle: Arc<Handle>,
        create_row: Option<CreateRow>,
    ) -> Result<(), CollabError> {
        let mut inner = self.inner.lock();
        if !handle.is_unpublished_browser() && inner.counted_handles() >= MAX_HANDLES_PER_ROOM {
            return Err(CollabError::Quota);
        }
        if let Some(row) = create_row {
            let replaces = match &inner.draft_owner {
                None => inner.create_row.is_none(),
                Some(owner) => *owner == handle.user_id && inner.create_row.is_some(),
            };
            if replaces {
                inner.create_row = Some(row);
                inner.draft_owner = Some(handle.user_id.clone());
            }
        }
        inner.last_activity = Instant::now();
        inner.pending.push(handle);
        Ok(())
    }

    /// Makes a pending handle a participant once its access was confirmed:
    /// it is greeted at once when the document is in memory, otherwise when
    /// the load installs it. `None` when the handle is no longer pending
    /// (closed meanwhile).
    pub fn activate(&self, handle_id: u64) -> Option<Effects> {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        let pos = inner.pending.iter().position(|h| h.id == handle_id)?;
        let handle = inner.pending.remove(pos);
        if !handle.activate() {
            return None;
        }
        if let Some(doc) = inner.doc.as_ref() {
            let mut frames = vec![hello(doc, &inner.gauge, inner.wire_epoch(), &handle)];
            frames.extend(doc_state(&inner.gauge, &handle));
            fx.greet(&handle, frames);
        }
        inner.participants.push(Participant::Local(handle));
        Some(fx)
    }

    /// Publishes a pending browser handle with the access the addon allows
    /// its user (`allowed`), called under the connection's opens lock while
    /// the handle's `Open` is still pending. Decided under the room lock and
    /// the handle's gate, in a fixed order: a closed handle, then no access
    /// (`Unavailable`), and only then a full room (`Busy`); a refused handle
    /// closes without frames. A published one becomes a participant and
    /// `queue` gets `Opened` (plus `Hello` and state when the document is in
    /// memory) while the gate is still held. `Err(None)`: the handle was
    /// closed before, by a path that answers nothing itself.
    pub fn publish_browser(
        &self,
        handle: &Arc<Handle>,
        request_id: u32,
        allowed: Option<CollabAccess>,
        queue: impl FnOnce(Vec<CollabFrame>),
    ) -> Result<(), (Option<CollabOpenRefusal>, Effects)> {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        let Some(pos) = inner.pending.iter().position(|h| h.id == handle.id) else {
            return Err((None, fx));
        };
        let gate = handle.lock_gate();
        if handle.is_closed() {
            return Err((None, fx));
        }
        let granted = super::handles::min_access(allowed, handle.ceiling());
        let refusal = match granted {
            None => Some(CollabOpenRefusal::Unavailable),
            Some(_) if inner.counted_handles() >= MAX_HANDLES_PER_ROOM => {
                Some(CollabOpenRefusal::Busy)
            }
            Some(_) => None,
        };
        if let Some(refusal) = refusal {
            if handle.close_gated(&gate) {
                fx.closed.push(handle.id);
            }
            drop(gate);
            inner.pending.remove(pos);
            return Err((Some(refusal), fx));
        }
        let granted = granted.expect("refused above when empty");
        handle.publish_gated(&gate, granted);
        inner.pending.remove(pos);
        inner.last_activity = Instant::now();
        let mut frames = vec![CollabFrame::Opened {
            request_id,
            handle: handle.id,
            access: granted,
        }];
        if let Some(doc) = inner.doc.as_ref() {
            frames.push(hello(doc, &inner.gauge, inner.wire_epoch(), handle));
            frames.extend(doc_state(&inner.gauge, handle));
        }
        inner.participants.push(Participant::Local(handle.clone()));
        queue(frames);
        drop(gate);
        Ok(())
    }

    /// Greets a participant again whose owed `Hello` an overflow dropped:
    /// under the room lock and the handle's gate, `queue` gets a fresh
    /// `Hello` and the state. Nothing when the handle left, closed or the
    /// document is not in memory (the install greets it then).
    pub fn regreet(&self, handle: &Handle, queue: impl FnOnce(CollabFrame, Option<CollabFrame>)) {
        let inner = self.inner.lock();
        if !inner
            .participants
            .iter()
            .any(|p| p.handle().id == handle.id)
        {
            return;
        }
        let Some(doc) = inner.doc.as_ref() else {
            return;
        };
        let hello = hello(doc, &inner.gauge, inner.wire_epoch(), handle);
        let state = doc_state(&inner.gauge, handle);
        handle.while_open(|| queue(hello, state));
    }

    /// Drops a participant (leave, disconnect, revoke): its presence goes,
    /// and the room's batch is written now when it holds the author's
    /// updates, so text others saw is never left only in memory.
    pub fn remove_handle(&self, handle: &Handle) -> Effects {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        inner.participants.retain(|p| p.handle().id != handle.id);
        inner.pending.retain(|h| h.id != handle.id);
        inner.last_activity = Instant::now();
        drop_presence(&mut inner, handle.id, &mut fx);
        if inner.queue.iter().any(|q| q.author == handle.user_id) {
            fx.flush_now = true;
        }
        fx
    }

    /// Closes every participant (or those of `user_id`) with `reason`.
    pub fn close_participants(&self, user_id: Option<&str>, reason: CollabCloseReason) -> Effects {
        self.close_where(|h| user_id.is_none_or(|u| h.user_id == u), reason)
    }

    /// The handles of the participants and of the pending handles.
    pub fn handles(&self) -> Vec<Arc<Handle>> {
        let inner = self.inner.lock();
        inner
            .participants
            .iter()
            .map(|p| p.handle().clone())
            .chain(inner.pending.iter().cloned())
            .collect()
    }

    /// Closes the participants `pick` selects with `reason`.
    pub fn close_where(
        &self,
        pick: impl Fn(&Handle) -> bool,
        reason: CollabCloseReason,
    ) -> Effects {
        let mut fx = Effects::default();
        let targets: Vec<Arc<Handle>> = self.handles().into_iter().filter(|h| pick(h)).collect();
        for handle in &targets {
            fx.merge(self.close_participants_handle(handle, reason));
        }
        fx
    }

    /// Closes one participant: its `Closed` goes out and it leaves the room
    /// (presence, batch), so no later fan-out reaches a closed handle.
    pub(super) fn close_participants_handle(
        &self,
        handle: &Handle,
        reason: CollabCloseReason,
    ) -> Effects {
        let mut fx = Effects::default();
        fx.close(handle, reason);
        fx.merge(self.remove_handle(handle));
        fx
    }

    /// Sync step 1 from a participant: the difference to its state vector,
    /// then the presence of the others. The difference is encoded under the
    /// lock and cut into pieces after it; the pieces form one bulk batch the
    /// browser applies as one transaction. A join ends a refusal of the
    /// handle's updates. A join made on a copy of another rebuild generation
    /// gets a new `Hello` instead, never a difference: the copy may hold
    /// what the store refused. Nothing goes to a handle that is no longer a
    /// participant (closed, revoked) when the document is read.
    /// A handle that needs a new client id (its tab dropped its copy) gets
    /// `fresh`, issued by the service, here and only with the `Hello` that
    /// carries it.
    pub fn join(
        &self,
        handle: &Handle,
        state_vector: &[u8],
        schema: u32,
        epoch: u64,
        fresh: Option<u64>,
    ) -> Effects {
        let mut fx = Effects::default();
        let sv = match validate::decode_state_vector(state_vector) {
            Ok(sv) => sv,
            Err(refusal) => return self.close_participants_handle(handle, close_reason(refusal)),
        };
        // The generation is read with the difference: the frames are cut and
        // sent off the lock, and a rebuild meanwhile must not let the browser
        // apply them to the rebuilt copy.
        let (diff, presence, epoch) = {
            let mut inner = self.inner.lock();
            if handle.is_closed()
                || !inner
                    .participants
                    .iter()
                    .any(|p| p.handle().id == handle.id)
            {
                return fx;
            }
            let Some(doc) = inner.doc.as_ref() else {
                fx.send(handle, CollabFrame::Resync { handle: handle.id });
                return fx;
            };
            // An id the service could not issue (it could not be registered)
            // leaves the handle unable to write safely.
            let renewed = handle.needs_client();
            if renewed {
                let Some(id) = fresh else {
                    drop(inner);
                    return self.close_participants_handle(handle, CollabCloseReason::Expired);
                };
                handle.renew_client(id);
            }
            if renewed || epoch != inner.wire_epoch() {
                fx.send(handle, hello(doc, &inner.gauge, inner.wire_epoch(), handle));
                if let Some(state) = doc_state(&inner.gauge, handle) {
                    fx.send(handle, state);
                }
                // The others knew the tab's cursor under its old id.
                if renewed {
                    drop_presence(&mut inner, handle.id, &mut fx);
                }
                return fx;
            }
            let txn = doc.transact();
            let doc_schema = tentaflow_richdoc::schema_version(&txn).unwrap_or(0);
            if handle.can_write() && schema < doc_schema {
                drop(txn);
                drop(inner);
                return self.close_participants_handle(handle, CollabCloseReason::Outdated);
            }
            let presence: Vec<CollabFrame> = inner
                .presence
                .others(handle.id)
                .map(|entry| CollabFrame::PeerPresence {
                    handle: handle.id,
                    client_id: entry.client_id,
                    user_id: entry.user_id.clone(),
                    name: entry.name.clone(),
                    tone: entry.tone,
                    clock: entry.clock,
                    anchor: entry.anchor.clone(),
                    head: entry.head.clone(),
                })
                .collect();
            (
                txn.encode_state_as_update_v1(&sv),
                presence,
                inner.wire_epoch(),
            )
        };
        // A large difference goes as several self-contained updates: the
        // browser holds one unfinished message up to a fixed size, and
        // dropping a larger one would only make it join again. One beyond
        // what a connection queues closes the handle the same way.
        let pieces = if diff.len() > SYNC_MAX_BYTES {
            Err(super::split::SplitError::TooLarge)
        } else {
            super::split::pieces(&diff, SYNC_PIECE_BYTES)
        };
        let pieces = match pieces {
            Ok(pieces) => pieces,
            Err(error) => {
                tracing::warn!(
                    addon = %self.key.addon_id,
                    bytes = diff.len(),
                    error = ?error,
                    "collab: sync too large for the browser"
                );
                return self.close_participants_handle(handle, CollabCloseReason::TooLarge);
            }
        };
        handle.set_refusing(false);
        let mut sync = update_frames(handle.id, &pieces, epoch, true);
        sync.extend(presence);
        fx.batches.push((handle.connection_id, sync));
        fx
    }

    /// An update typed by a participant: checked, measured when it may take
    /// the note past its size limit, applied, fanned out to the others and
    /// queued for the room's batch. An update the limit refuses is answered
    /// with `Refused{note_full}`, and the handle's later updates (built on
    /// it) are dropped until it joins again. An update made on a copy of
    /// another rebuild generation is dropped: the tab takes the new `Hello`
    /// and sets its edits aside.
    pub fn client_update(
        &self,
        handle: &Arc<Handle>,
        seq: u64,
        data: Vec<u8>,
        epoch: u64,
        now: Instant,
    ) -> Effects {
        self.client_update_now(handle, seq, data, epoch, now, false)
    }

    /// `replay`: a deferred update applied by the commit that held it back.
    fn client_update_now(
        &self,
        handle: &Arc<Handle>,
        seq: u64,
        data: Vec<u8>,
        epoch: u64,
        now: Instant,
        replay: bool,
    ) -> Effects {
        let mut fx = Effects::default();
        if !handle.can_write() {
            return self.close_participants_handle(handle, CollabCloseReason::Invalid);
        }
        let checked = match validate::check_client_update(&data, &handle.allowed_clients()) {
            Ok(checked) => checked,
            Err(refusal) => {
                tracing::warn!(
                    handle = handle.id,
                    bytes = data.len(),
                    refusal = refusal.kind(),
                    "collab: client update refused"
                );
                return self.close_participants_handle(handle, close_reason(refusal));
            }
        };
        if handle.is_refusing() {
            return fx;
        }
        let mut inner = self.inner.lock();
        // A released room takes nothing more: its last write is done. The
        // handle is checked again here, where the update is applied: a
        // release closes its participants before its last write.
        if inner.retired
            || inner.sealed
            || epoch != inner.wire_epoch()
            || handle.is_closed()
            || !inner
                .participants
                .iter()
                .any(|p| p.handle().id == handle.id)
        {
            return fx;
        }
        // Checked under the same lock that applies the update: a commit
        // never sees the document change between its check and its apply.
        if inner.committing && !replay {
            inner.deferred.push(Deferred {
                handle: handle.clone(),
                seq,
                data,
                epoch,
                now,
            });
            return fx;
        }
        let Some(doc) = inner.doc.as_ref() else {
            fx.send(handle, CollabFrame::Resync { handle: handle.id });
            return fx;
        };
        let measured = if checked.inserts && inner.gauge.may_exceed(data.len()) {
            match measure_with(doc, &data, &inner.gauge) {
                Ok(Some(size)) => Some(size),
                Ok(None) => {
                    tracing::debug!(handle = handle.id, "collab: update refused, note full");
                    handle.set_refusing(true);
                    handle.mark_needs_client();
                    fx.send(
                        handle,
                        CollabFrame::Refused {
                            handle: handle.id,
                            seq,
                            error: CollabTaskError::NoteFull,
                        },
                    );
                    if !std::mem::replace(&mut inner.gauge.full, true) {
                        broadcast_doc_state(&inner, &mut fx);
                    }
                    return fx;
                }
                Err(_) => {
                    drop(inner);
                    return self.close_participants_handle(handle, CollabCloseReason::Invalid);
                }
            }
        } else {
            None
        };
        let missing = {
            let mut txn = doc.transact_mut();
            if txn.apply_update(checked.update).is_err() {
                drop(txn);
                drop(inner);
                return self.close_participants_handle(handle, CollabCloseReason::Invalid);
            }
            txn.has_missing_updates()
        };
        inner.revision += 1;
        let changed = match measured {
            Some(size) => inner.gauge.measured(size),
            // A deletion while full may be what frees the note.
            None if inner.gauge.full && !checked.inserts => {
                match NoteSize::of(inner.doc.as_ref().expect("checked above")) {
                    Ok(size) => inner.gauge.measured(size),
                    Err(_) => false,
                }
            }
            None => {
                inner.gauge.grow(data.len());
                false
            }
        };
        if changed {
            broadcast_doc_state(&inner, &mut fx);
        }
        inner.last_activity = now;
        inner.edited = true;
        inner.last_edit = now;
        inner.state_dirty = true;
        fx.materialize = true;
        for p in &inner.participants {
            let other = p.handle();
            if other.id != handle.id {
                fx.send(
                    other,
                    CollabFrame::RemoteUpdate {
                        handle: other.id,
                        data: data.clone(),
                        batch: None,
                        left: None,
                        total: None,
                        epoch: inner.wire_epoch(),
                        sync: false,
                    },
                );
            }
        }
        let item = Queued {
            author: handle.user_id.clone(),
            handle: handle.id,
            authority: handle.authority.get().cloned(),
            seq,
            data,
        };
        if missing {
            inner.held_bytes += item.data.len();
            inner.held.push(item);
            if inner.held_bytes > MAX_HELD_BYTES {
                fx.reload = true;
            }
            return fx;
        }
        release_held(&mut inner, &mut fx);
        enqueue(&mut inner, &mut fx, item);
        fx
    }

    /// Presence of a participant, fanned out with its identity.
    pub fn presence(
        &self,
        handle: &Handle,
        clock: u32,
        anchor: Option<Vec<u8>>,
        head: Option<Vec<u8>>,
        now: Instant,
    ) -> Effects {
        let mut fx = Effects::default();
        let too_long = |p: &Option<Vec<u8>>| {
            p.as_ref()
                .is_some_and(|b| b.len() > validate::MAX_POSITION_BYTES)
        };
        if too_long(&anchor) || too_long(&head) {
            return self.close_participants_handle(handle, CollabCloseReason::TooLarge);
        }
        let mut inner = self.inner.lock();
        let who = PresenceIdentity {
            handle: handle.id,
            client_id: handle.client_id(),
            user_id: &handle.user_id,
            name: &handle.name,
            tone: handle.tone,
        };
        let Some(entry) = inner
            .presence
            .update(who, clock, anchor, head, now)
            .cloned()
        else {
            return fx;
        };
        for p in &inner.participants {
            let other = p.handle();
            if other.id != handle.id {
                fx.send(
                    other,
                    CollabFrame::PeerPresence {
                        handle: other.id,
                        client_id: entry.client_id,
                        user_id: entry.user_id.clone(),
                        name: entry.name.clone(),
                        tone: entry.tone,
                        clock: entry.clock,
                        anchor: entry.anchor.clone(),
                        head: entry.head.clone(),
                    },
                );
            }
        }
        fx
    }

    /// Takes the room's unsaved updates for writing, grouped into runs of
    /// consecutive updates of one author, each merged into one row (or kept
    /// apart when the merge would pass [`ROW_MAX_BYTES`]). `None` when there
    /// are none. After a failed write it takes only the updates of the batch
    /// that failed ([`RoomInner::retrying`]). Called under `first_write_lock`,
    /// so no other batch is being written.
    pub fn take_batch(&self) -> Option<Batch> {
        let mut inner = self.inner.lock();
        if inner.queue.is_empty() {
            return None;
        }
        inner.flushing = true;
        let retrying = std::mem::take(&mut inner.retrying);
        let left_queued = retrying > 0 && retrying < inner.queue.len();
        let items = if left_queued {
            let later = inner.queue.split_off(retrying);
            std::mem::replace(&mut inner.queue, later)
        } else {
            std::mem::take(&mut inner.queue)
        };
        inner.queue_bytes = inner.queue.iter().map(|q| q.data.len()).sum();
        drop(inner);
        let mut runs: Vec<Run> = Vec::new();
        let mut start = 0;
        while start < items.len() {
            let author = &items[start].author;
            let end = start
                + items[start..]
                    .iter()
                    .take_while(|q| q.author == *author)
                    .count();
            let raw = &items[start..end];
            let bytes: usize = raw.iter().map(|q| q.data.len()).sum();
            let merged = if raw.len() > 1 && bytes <= ROW_MAX_BYTES {
                // Every part decoded when it was accepted; a merge that
                // fails is written part by part instead.
                yrs::merge_updates_v1(raw.iter().map(|q| q.data.as_slice())).ok()
            } else {
                None
            };
            let rows: Vec<NewRow> = match merged {
                Some(data) => vec![NewRow {
                    kind: UpdateKind::Edit,
                    data,
                }],
                None => raw
                    .iter()
                    .map(|q| NewRow {
                        kind: UpdateKind::Edit,
                        data: q.data.clone(),
                    })
                    .collect(),
            };
            runs.push(Run {
                author: author.clone(),
                row_ids: rows
                    .iter()
                    .map(|r| super::store::row_id(&self.key.doc_id, &r.data))
                    .collect(),
                rows,
            });
            start = end;
        }
        Some(Batch {
            runs,
            items,
            left_queued,
        })
    }

    /// Ends a batch, written whole or not at all. Written: `Saved` to the
    /// handles whose updates it held. Failed and retryable: it goes back to
    /// the front of the queue, in order. Failed for good (no parent row,
    /// too large to replicate, or cut short or failed unclassified more than
    /// [`MAX_BATCH_FAILURE_RETRIES`] times): it is dropped with the later updates of its
    /// authors, which may build on it, the document is dropped at once (it
    /// holds what was refused), the rebuild generation is raised, every
    /// participant gets `Reset` and the room is rebuilt from the store; the
    /// other queued updates are confirmed
    /// only after the rebuilt document shows they do not depend on what was
    /// dropped.
    pub fn finish_batch(&self, batch: Batch, outcome: Result<(), CollabError>) -> Effects {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        inner.flushing = false;
        if matches!(
            &outcome,
            Err(CollabError::Write(StorageSqlError::RemoteStorage))
        ) {
            // No local generation or snapshot may be committed after a move.
            // A fresh open must resolve the policy again before loading any data.
            inner.sealed = true;
            inner.retired = true;
            inner.epoch_unsaved = false;
            inner.edited = false;
            inner.queue.clear();
            inner.queue_bytes = 0;
            inner.recheck.clear();
            inner.retrying = 0;
            for p in inner.participants.drain(..) {
                fx.close(p.handle(), CollabCloseReason::RemoteStorage);
            }
            for h in inner.pending.drain(..) {
                fx.close(&h, CollabCloseReason::RemoteStorage);
            }
            invalidate(&mut inner, &mut fx);
            return fx;
        }
        if outcome.is_ok() {
            let mut seqs: HashMap<u64, u64> = HashMap::new();
            for item in &batch.items {
                let entry = seqs.entry(item.handle).or_insert(item.seq);
                *entry = (*entry).max(item.seq);
            }
            if inner.doc.is_some() {
                for run in &batch.runs {
                    inner.own_rows.extend(run.row_ids.iter().cloned());
                }
            } else {
                // Stored while a rebuild has no document: a load that read
                // the store before this batch lacks it and is stale.
                inner.load_token += 1;
            }
            fx.materialize = true;
            for p in &inner.participants {
                let handle = p.handle();
                if let Some(&upto_seq) = seqs.get(&handle.id) {
                    handle.mark_stored();
                    fx.send(
                        handle,
                        CollabFrame::Saved {
                            handle: handle.id,
                            upto_seq,
                        },
                    );
                }
            }
        }
        let bounded = matches!(
            &outcome,
            Err(CollabError::Write(
                StorageSqlError::Timeout | StorageSqlError::Internal(_)
            ))
        );
        if bounded {
            inner.batch_failures += 1;
        }
        // A missing policy decision cannot prove the edit is invalid. With
        // no client left to replay it, retain the batch at bounded frequency.
        inner.unavailable_retries = if inner.participants.is_empty()
            && inner.pending.is_empty()
            && matches!(&outcome, Err(CollabError::Write(e)) if e.is_store_outage())
        {
            inner.unavailable_retries.saturating_add(1).min(6)
        } else {
            0
        };
        let over_budget = bounded && inner.batch_failures > MAX_BATCH_FAILURE_RETRIES;
        let retry = matches!(&outcome, Err(e) if e.is_retryable()) && !over_budget;
        if !retry {
            // The batch left the head of the queue: the next one starts its
            // own count.
            inner.batch_failures = 0;
        }
        fx.retry = retry;
        let rest = if outcome.is_ok() {
            Vec::new()
        } else {
            batch.items
        };
        let mut failed_authors: HashSet<String> = HashSet::new();
        if let Err(e) = &outcome {
            if retry {
                tracing::warn!(
                    addon = %self.key.addon_id,
                    error = e.kind(),
                    "collab: batch write failed, retrying"
                );
                inner.retrying = rest.len();
                let mut queue = rest;
                queue.append(&mut inner.queue);
                inner.queue_bytes = queue.iter().map(|q| q.data.len()).sum();
                inner.queue = queue;
            } else {
                if over_budget {
                    tracing::error!(
                        addon = %self.key.addon_id,
                        error = e.kind(),
                        attempts = MAX_BATCH_FAILURE_RETRIES + 1,
                        bytes = rest.iter().map(|q| q.data.len()).sum::<usize>(),
                        "collab: batch failed on every attempt, dropped, participants reset"
                    );
                } else {
                    tracing::warn!(
                        addon = %self.key.addon_id,
                        error = e.kind(),
                        bytes = rest.iter().map(|q| q.data.len()).sum::<usize>(),
                        "collab: batch refused by the store, participants reset"
                    );
                }
                failed_authors = rest.into_iter().map(|q| q.author).collect();
            }
        }
        if !retry && !inner.queue.is_empty() {
            if inner.queue_bytes >= BATCH_MAX_BYTES {
                fx.flush_now = true;
            } else {
                fx.flush_later = true;
            }
        }
        if failed_authors.is_empty() {
            return fx;
        }
        // The document holds what was refused, and so may every tab: it
        // goes now, under the same lock, so no snapshot, join or write
        // without a client sees it, and every participant is told to drop
        // its copy (`Reset`), since Yjs cannot take a deletion back and a
        // `Hello` would merge into it. The other authors' queued updates may
        // build on the refused ones; they wait for the rebuilt document.
        let queued = std::mem::take(&mut inner.queue);
        inner.queue_bytes = 0;
        inner.recheck.extend(
            queued
                .into_iter()
                .filter(|q| !failed_authors.contains(&q.author)),
        );
        fx.flush_now = false;
        fx.flush_later = false;
        fx.reload = rebuild(&mut inner, &mut fx);
        // A draft whose first write was refused ends: its parent row is not
        // there to write into, so its authors' handles close.
        let draft_authors: Vec<Arc<Handle>> = if inner.create_row.is_some() {
            inner
                .participants
                .iter()
                .map(|p| p.handle().clone())
                .filter(|h| failed_authors.contains(&h.user_id))
                .collect()
        } else {
            Vec::new()
        };
        drop(inner);
        for handle in &draft_authors {
            fx.merge(self.close_participants_handle(handle, CollabCloseReason::NotFound));
        }
        fx
    }

    /// The rebuild generation while the store does not hold it.
    pub fn unsaved_epoch(&self) -> Option<u64> {
        let inner = self.inner.lock();
        inner.epoch_unsaved.then_some(inner.epoch)
    }

    /// The store holds `epoch`; a generation raised meanwhile stays unsaved.
    pub fn epoch_stored(&self, epoch: u64) {
        let mut inner = self.inner.lock();
        if inner.epoch == epoch {
            inner.epoch_unsaved = false;
        }
    }

    /// Marks the room released. Called under `first_write_lock`, where a
    /// handle is registered too, so none joins a released room.
    pub fn retire(&self) {
        self.inner.lock().retired = true;
    }

    pub fn is_retired(&self) -> bool {
        self.inner.lock().retired
    }

    /// The instance's crash counter, set before the room is installed.
    pub fn set_crash_gen(&self, crash_gen: u64) {
        self.inner.lock().crash_gen = crash_gen;
    }

    /// Whether the room may not go without a crash being counted: it holds
    /// updates it applied (and may have fanned out) that are not stored,
    /// queued or held for a missing one, or its generation is exhausted.
    /// Updates kept for a recheck do not count: they exist only after a
    /// `Reset` to a generation stored before any `Hello`, so no tab can
    /// bring back what dropping them leaves out.
    pub fn has_unsaved_pieces(&self) -> bool {
        let inner = self.inner.lock();
        !inner.queue.is_empty() || !inner.held.is_empty() || inner.exhausted
    }

    /// Takes no more updates (a release is writing the room out); `false`
    /// undoes it when the release does not go through.
    pub fn seal(&self, sealed: bool) {
        self.inner.lock().sealed = sealed;
    }

    /// Whether the room holds unsaved updates (release and shutdown write
    /// them).
    pub fn has_queued(&self) -> bool {
        let inner = self.inner.lock();
        !inner.queue.is_empty() || !inner.recheck.is_empty()
    }

    /// The document's state vector; `None` until loaded.
    pub fn state_vector(&self) -> Option<StateVector> {
        let inner = self.inner.lock();
        inner.doc.as_ref().map(|doc| doc.transact().state_vector())
    }

    pub(super) fn set_live_peers(&self, peers: HashMap<String, u64>) {
        self.inner.lock().live_peers = peers;
    }

    pub(crate) fn shares_session(&self, peer: &str, connection: u64) -> bool {
        let inner = self.inner.lock();
        !inner.retired
            && !inner.participants.is_empty()
            && inner.doc.is_some()
            && inner.live_peers.get(peer) == Some(&connection)
    }

    pub(super) fn retry_delay(&self) -> Duration {
        super::RETRY_DELAY * (1 << self.inner.lock().unavailable_retries.saturating_sub(1))
    }

    pub(super) fn batch_delay(&self) -> Duration {
        if self.inner.lock().live_peers.is_empty() {
            BATCH_DELAY
        } else {
            Duration::from_millis(100)
        }
    }

    // Only compare stored states. A state vector alone misses delete-only edits.
    pub(super) fn live_snapshot(&self, previous: Option<u64>) -> Option<(u64, yrs::Snapshot)> {
        let inner = self.inner.lock();
        if previous == Some(inner.revision)
            || !inner.held.is_empty()
            || !inner.queue.is_empty()
            || !inner.recheck.is_empty()
            || inner.flushing
            || inner.committing
        {
            return None;
        }
        let snapshot = inner.doc.as_ref()?.transact().snapshot();
        Some((inner.revision, snapshot))
    }

    // Remote cursors never enter the local presence map or get relayed.
    pub(super) fn local_cursors(&self) -> Option<Vec<super::live::Cursor>> {
        let inner = self.inner.lock();
        if inner.retired
            || inner.participants.is_empty()
            || inner.doc.is_none()
            || inner.create_row.is_some()
        {
            return None;
        }
        Some(
            inner
                .presence
                .others(0)
                .map(super::live::Cursor::from)
                .collect(),
        )
    }

    /// The participants: handles confirmed and greeted.
    pub fn participants(&self) -> Vec<Arc<Handle>> {
        let inner = self.inner.lock();
        inner
            .participants
            .iter()
            .map(|p| p.handle().clone())
            .collect()
    }

    /// The participants whose next `Hello` must carry a new client id.
    pub fn needing_client(&self) -> Vec<Arc<Handle>> {
        let inner = self.inner.lock();
        inner
            .participants
            .iter()
            .map(|p| p.handle())
            .filter(|h| h.needs_client())
            .cloned()
            .collect()
    }

    /// A snapshot of the document for a version, when one is `due` and
    /// everything the document holds is stored (nothing queued, held,
    /// being written or committed): a version never names state the store
    /// may not keep. Taking it marks the document versioned.
    pub fn version_point(&self, now: Instant, due: VersionDue) -> Option<yrs::Snapshot> {
        let mut inner = self.inner.lock();
        let wanted = match due {
            VersionDue::Idle => {
                inner.edited
                    && (inner.participants.is_empty()
                        || now.duration_since(inner.last_edit) >= super::versions::VERSION_IDLE)
            }
            VersionDue::Edited => inner.edited,
            VersionDue::Always => true,
        };
        let quiet = inner.held.is_empty()
            && inner.queue.is_empty()
            && inner.recheck.is_empty()
            && !inner.flushing
            && !inner.committing;
        if !wanted || !quiet {
            return None;
        }
        let snapshot = inner.doc.as_ref()?.transact().snapshot();
        inner.edited = false;
        Some(snapshot)
    }

    /// The version point of a restore from a copy that saw `base`: the
    /// document's snapshot when it is still exactly `base` (state vector and
    /// deletions alike, so a concurrent deletion is stale too). A refusal
    /// leaves the room's due version as it was. `RateLimited`: unsaved or
    /// arriving edits, the browser asks again.
    pub fn restore_point(&self, base: &yrs::Snapshot) -> Result<yrs::Snapshot, CollabTaskError> {
        let mut inner = self.inner.lock();
        let quiet = inner.held.is_empty()
            && inner.queue.is_empty()
            && inner.recheck.is_empty()
            && !inner.flushing
            && !inner.committing;
        if !quiet {
            return Err(CollabTaskError::RateLimited);
        }
        let snapshot = inner
            .doc
            .as_ref()
            .ok_or(CollabTaskError::RateLimited)?
            .transact()
            .snapshot();
        if !super::versions::same_snapshot(&snapshot, base) {
            return Err(CollabTaskError::Stale);
        }
        inner.edited = false;
        Ok(snapshot)
    }

    /// A version taken from [`Room::version_point`] was not stored: it is
    /// due again.
    pub fn version_failed(&self) {
        self.inner.lock().edited = true;
    }

    /// The document for a write without a client; `None` until loaded.
    pub fn snapshot(&self) -> Option<Snapshot> {
        let inner = self.inner.lock();
        let doc = inner.doc.as_ref()?;
        let txn = doc.transact();
        Some(Snapshot {
            state: txn.encode_state_as_update_v1(&StateVector::default()),
            state_vector: txn.state_vector(),
            revision: inner.revision,
            epoch: inner.wire_epoch(),
        })
    }

    /// Starts committing a write without a client computed on a snapshot
    /// of `revision` (`None`: one taken after this call, the document then
    /// stays as it is): only when the document is still exactly that
    /// and everything in it is stored (no queued update, none held for a
    /// predecessor), so the write neither overrides an edit it did not see
    /// nor is confirmed on top of an edit a crash would lose. Until
    /// [`Room::end_commit`], client updates wait and peer rows stay unread.
    pub fn begin_commit(&self, revision: Option<u64>) -> bool {
        let mut inner = self.inner.lock();
        let same = inner.doc.is_some() && revision.is_none_or(|r| inner.revision == r);
        if !same
            || !inner.held.is_empty()
            || !inner.queue.is_empty()
            || !inner.recheck.is_empty()
            || inner.flushing
        {
            return false;
        }
        inner.committing = true;
        true
    }

    /// Ends a commit. A stored write (`Some`) is applied and sent to every
    /// participant, a large one as one bulk batch of `pieces` per
    /// participant; `size` is the document's exact size after it, which
    /// the live document now has. Then the client updates that waited are
    /// applied in arrival order.
    pub fn end_commit(&self, stored: Option<OwnWrite<'_>>) -> Effects {
        let mut fx = Effects::default();
        if let Some(own) = stored {
            let mut inner = self.inner.lock();
            if let Some(doc) = inner.doc.as_ref() {
                if let Ok(update) = Update::decode_v1(own.data) {
                    let _ = doc.transact_mut().apply_update(update);
                }
                inner.revision += 1;
                inner.own_rows.extend(own.row_ids);
                inner.state_dirty = true;
                inner.last_activity = Instant::now();
                fx.materialize = true;
                if own.version {
                    inner.edited = false;
                } else {
                    inner.edited = true;
                    inner.last_edit = Instant::now();
                }
                if inner.gauge.measured(own.size) {
                    broadcast_doc_state(&inner, &mut fx);
                }
                for p in &inner.participants {
                    let handle = p.handle();
                    if own.pieces.len() > 1 {
                        fx.batches.push((
                            handle.connection_id,
                            update_frames(handle.id, &own.pieces, inner.wire_epoch(), false),
                        ));
                    } else {
                        fx.send(
                            handle,
                            CollabFrame::RemoteUpdate {
                                handle: handle.id,
                                data: own.data.to_vec(),
                                batch: None,
                                left: None,
                                total: None,
                                epoch: inner.wire_epoch(),
                                sync: false,
                            },
                        );
                    }
                }
            }
        }
        // Updates arriving while the waiting ones are applied queue behind
        // them, so each handle's order holds.
        loop {
            let deferred = {
                let mut inner = self.inner.lock();
                if inner.deferred.is_empty() {
                    inner.committing = false;
                    return fx;
                }
                std::mem::take(&mut inner.deferred)
            };
            for d in deferred {
                fx.merge(self.client_update_now(&d.handle, d.seq, d.data, d.epoch, d.now, true));
            }
        }
    }

    /// The addon's view stopped (or started again) holding the document's
    /// current text; participants hear a change.
    pub fn set_unindexed(&self, unindexed: bool) -> Effects {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        let mut changed = std::mem::replace(&mut inner.gauge.unindexed, unindexed) != unindexed;
        // A document over the limit was found by the materializer.
        if unindexed && !inner.gauge.full {
            if let Some(Ok(size)) = inner.doc.as_ref().map(NoteSize::of) {
                if size.over() {
                    changed |= inner.gauge.measured(size);
                }
            }
        }
        if changed {
            broadcast_doc_state(&inner, &mut fx);
        }
        fx
    }

    /// Rows other writers added (a peer through replication, the backfill
    /// of first updates): applied and sent to every participant.
    pub fn catch_up(&self, rows: Vec<super::store::StoredRow>, last_rowid: i64) -> Effects {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        // Read again once the commit ends (the write feeds the room).
        if inner.committing {
            return fx;
        }
        let Some(doc) = inner.doc.as_ref() else {
            return fx;
        };
        let mut fresh = Vec::new();
        let missing = {
            let mut txn = doc.transact_mut();
            for (id, data) in rows {
                if inner.own_rows.contains(&id) {
                    continue;
                }
                match Update::decode_v1(&data).map(|u| txn.apply_update(u)) {
                    Ok(Ok(())) => fresh.push(data),
                    _ => tracing::warn!(
                        addon = %self.key.addon_id,
                        bytes = data.len(),
                        "collab: unreadable update row skipped"
                    ),
                }
            }
            txn.has_missing_updates()
        };
        // A stored row may be what local updates held for a missing one
        // waited for: they are written now, not on the next local update.
        if !missing {
            release_held(&mut inner, &mut fx);
        }
        inner.own_rows.clear();
        inner.upto_rowid = inner.upto_rowid.max(last_rowid);
        if !fresh.is_empty() {
            inner.revision += 1;
            inner.state_dirty = true;
            fx.materialize = true;
        }
        for data in fresh {
            inner.gauge.grow(data.len());
            for p in &inner.participants {
                let handle = p.handle();
                fx.send(
                    handle,
                    CollabFrame::RemoteUpdate {
                        handle: handle.id,
                        data: data.clone(),
                        batch: None,
                        left: None,
                        total: None,
                        epoch: inner.wire_epoch(),
                        sync: false,
                    },
                );
            }
        }
        fx
    }

    pub fn upto_rowid(&self) -> i64 {
        self.inner.lock().upto_rowid
    }

    /// Ids of the rows this room wrote since its last catch-up.
    pub fn own_rows(&self) -> HashSet<String> {
        self.inner.lock().own_rows.clone()
    }

    /// Drops the document and the held updates before a rebuild from the
    /// store. The held updates were fanned out, so this is a rebuild like a
    /// refusal: a new generation and `Reset`. `false` when the generation is
    /// exhausted and the room is not loaded again.
    pub fn unload(&self) -> (Effects, bool) {
        let mut fx = Effects::default();
        let mut inner = self.inner.lock();
        // Dropped already (a refused batch did it under its lock).
        if inner.doc.is_none() {
            return (fx, !inner.exhausted);
        }
        let reload = rebuild(&mut inner, &mut fx);
        (fx, reload)
    }

    /// Closes the handles Core did not confirm within
    /// [`CONFIRM_DEADLINE`] (the addon did not answer, or had no exports):
    /// a handle never waits pending for good, and its tab hears `Closed`.
    pub fn close_unconfirmed(&self, now: Instant) -> Effects {
        let overdue: Vec<Arc<Handle>> = self
            .inner
            .lock()
            .pending
            .iter()
            .filter(|h| now.saturating_duration_since(h.opened_at) >= CONFIRM_DEADLINE)
            .cloned()
            .collect();
        let mut fx = Effects::default();
        for handle in &overdue {
            tracing::warn!(
                handle = handle.id,
                "collab: access not confirmed in time, handle closed"
            );
            fx.merge(self.close_participants_handle(handle, CollabCloseReason::Revoked));
        }
        fx
    }

    /// Presence expiry and what else is due.
    pub fn maintain(&self, now: Instant) -> (Effects, Due) {
        let mut fx = Effects::default();
        let mut due = Due::default();
        let mut inner = self.inner.lock();
        let gone = inner.presence.expire(now);
        if !gone.is_empty() {
            for p in &inner.participants {
                let handle = p.handle();
                fx.send(
                    handle,
                    CollabFrame::PresenceGone {
                        handle: handle.id,
                        client_ids: gone.clone(),
                    },
                );
            }
        }
        let Some(doc) = inner.doc.as_ref() else {
            // A room whose load or rebuild failed holds no document. Once no
            // handle waits for it, no load runs and nothing unwritten is
            // left, it goes too, so it does not hold an instance's room
            // slot forever. Updates kept for a recheck belong to handles the
            // failed load closed; their tabs still hold them.
            due.release = inner.participants.is_empty()
                && inner.pending.is_empty()
                && inner.held.is_empty()
                && inner.queue.is_empty()
                && !inner.exhausted
                && !inner.flushing
                && !self.loading.load(Ordering::Acquire)
                && now.duration_since(inner.last_activity) >= ROOM_IDLE_RELEASE;
            return (fx, due);
        };
        let quiet = inner.held.is_empty()
            && inner.queue.is_empty()
            && inner.recheck.is_empty()
            && !inner.flushing;
        if inner.participants.is_empty() {
            due.release = quiet && now.duration_since(inner.last_activity) >= ROOM_IDLE_RELEASE;
        }
        // The cache holds only what the update rows hold: never a held or
        // unwritten update, which would otherwise survive in this node's
        // cache alone.
        if inner.state_dirty
            && quiet
            && (due.release || now.duration_since(inner.last_save) >= STATE_SAVE_INTERVAL)
        {
            let txn = doc.transact();
            let schema = tentaflow_richdoc::schema_version(&txn).unwrap_or(0);
            due.save = Some((
                txn.encode_state_as_update_v1(&StateVector::default()),
                inner.upto_rowid,
                schema,
            ));
            drop(txn);
            inner.state_dirty = false;
            inner.last_save = now;
        }
        (fx, due)
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        let inner = self.inner.lock();
        let doc = inner.doc.as_ref().expect("loaded");
        let txn = doc.transact();
        tentaflow_richdoc::from_ydoc(&txn)
            .map(|(_, d)| tentaflow_richdoc::serialize(&d))
            .expect("readable")
    }
}

/// Process-wide ids of bulk batches; a browser tells the pieces of one
/// batch from those of another by it.
static NEXT_BATCH: AtomicU32 = AtomicU32::new(1);

/// A fresh bulk batch id (never 0).
pub fn next_batch() -> u32 {
    loop {
        let id = NEXT_BATCH.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

/// `RemoteUpdate` frames of `pieces` for one handle: one plain frame, or a
/// batch whose frames carry its id, how many pieces follow and how many
/// it has.
/// `sync`: the frames answer a `Join`.
fn update_frames(handle: u64, pieces: &[Vec<u8>], epoch: u64, sync: bool) -> Vec<CollabFrame> {
    if pieces.len() == 1 {
        return vec![CollabFrame::RemoteUpdate {
            handle,
            data: pieces[0].clone(),
            batch: None,
            left: None,
            total: None,
            epoch,
            sync,
        }];
    }
    let batch = next_batch();
    let last = pieces.len() - 1;
    pieces
        .iter()
        .enumerate()
        .map(|(i, data)| CollabFrame::RemoteUpdate {
            handle,
            data: data.clone(),
            batch: Some(batch),
            left: Some((last - i) as u32),
            total: Some(pieces.len() as u32),
            epoch,
            sync,
        })
        .collect()
}

/// Takes the presence of handle `id` away from the other participants.
fn drop_presence(inner: &mut RoomInner, id: u64, fx: &mut Effects) {
    if let Some(client_id) = inner.presence.remove(id) {
        for p in &inner.participants {
            let other = p.handle();
            fx.send(
                other,
                CollabFrame::PresenceGone {
                    handle: other.id,
                    client_ids: vec![client_id],
                },
            );
        }
    }
}

/// Measures the document with `data` applied on a copy. `None` when the
/// update takes it past a limit and grows it; an update that leaves an
/// oversized note smaller is accepted.
fn measure_with(doc: &Doc, data: &[u8], gauge: &Gauge) -> Result<Option<NoteSize>, CollabError> {
    let state = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    let copy = tentaflow_richdoc::new_ydoc(None);
    {
        let mut txn = copy.transact_mut();
        let base = Update::decode_v1(&state).map_err(|_| CollabError::Corrupt)?;
        txn.apply_update(base).map_err(|_| CollabError::Corrupt)?;
        let update = Update::decode_v1(data).map_err(|_| CollabError::Corrupt)?;
        txn.apply_update(update).map_err(|_| CollabError::Corrupt)?;
    }
    let after = NoteSize::of(&copy)?;
    if !after.over() {
        return Ok(Some(after));
    }
    let before = if gauge.grown == 0 {
        NoteSize {
            note: gauge.note,
            state: gauge.state,
        }
    } else {
        NoteSize::of(doc)?
    };
    let grows = after.note > before.note.max(COLLAB_NOTE_MAX_BYTES)
        || after.state > before.state.max(SYNC_MAX_BYTES);
    Ok((!grows).then_some(after))
}

/// `DocState` for one handle, when there is something to tell.
fn doc_state(gauge: &Gauge, handle: &Handle) -> Option<CollabFrame> {
    (gauge.full || gauge.unindexed).then_some(CollabFrame::DocState {
        handle: handle.id,
        full: gauge.full,
        unindexed: gauge.unindexed,
    })
}

/// Tells every participant the document's state after it changed.
fn broadcast_doc_state(inner: &RoomInner, fx: &mut Effects) {
    for p in &inner.participants {
        let handle = p.handle();
        fx.send(
            handle,
            CollabFrame::DocState {
                handle: handle.id,
                full: inner.gauge.full,
                unindexed: inner.gauge.unindexed,
            },
        );
    }
}

/// Drops the document and what was held for it; participants are told to
/// join again once it is back (`Resync`), or, when it held content the store
/// refused (`reset`), to drop their copy and take the next `Hello` whole.
/// Nothing of it is saved after this.
/// Drops a document whose tabs may hold updates the store will not have:
/// the generation goes up (stored before any `Hello` carries it) and every
/// participant gets `Reset`. At the generation limit the participants are
/// closed instead and the room stays unloaded; `false` then.
fn rebuild(inner: &mut RoomInner, fx: &mut Effects) -> bool {
    if inner.epoch >= MAX_DOC_EPOCH {
        tracing::error!("collab: document generation exhausted, room closed");
        inner.exhausted = true;
        invalidate(inner, fx);
        for p in &inner.participants {
            fx.close(p.handle(), CollabCloseReason::Expired);
        }
        inner.participants.clear();
        return false;
    }
    inner.epoch += 1;
    inner.epoch_unsaved = true;
    invalidate(inner, fx);
    true
}

fn invalidate(inner: &mut RoomInner, fx: &mut Effects) {
    inner.doc = None;
    inner.load_token += 1;
    inner.revision += 1;
    inner.held.clear();
    inner.held_bytes = 0;
    inner.own_rows.clear();
    inner.state_dirty = false;
    for p in &inner.participants {
        let handle = p.handle();
        handle.mark_needs_client();
        fx.send(handle, CollabFrame::Reset { handle: handle.id });
    }
}

/// Puts the updates kept back by a refused batch onto the document just
/// rebuilt from the store, in their order. They are checked together, not
/// one by one, so one that needs a later one of the same queue still
/// integrates; the updates that do not integrate even with all the others
/// build on what the store refused, and every update of their authors is
/// dropped (those tabs set their edits aside on `Reset`). The rest are
/// queued for writing. The checks run on copies, so the live document never
/// holds a dangling update.
fn recheck_queue(inner: &mut RoomInner, fx: &mut Effects) {
    let mut items = std::mem::take(&mut inner.recheck);
    let Some(doc) = inner.doc.as_ref() else {
        return;
    };
    if items.is_empty() {
        return;
    }
    let base = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    loop {
        let integrates = integrating(&base, &items);
        let failed: HashSet<String> = items
            .iter()
            .zip(&integrates)
            .filter(|(_, ok)| !**ok)
            .map(|(q, _)| q.author.clone())
            .collect();
        if failed.is_empty() {
            break;
        }
        tracing::warn!(
            authors = failed.len(),
            "collab: queued updates depending on a refused batch dropped"
        );
        items.retain(|q| !failed.contains(&q.author));
    }
    {
        let mut txn = doc.transact_mut();
        for item in &items {
            if let Ok(update) = Update::decode_v1(&item.data) {
                let _ = txn.apply_update(update);
            }
        }
    }
    if !items.is_empty() {
        inner.revision += 1;
        inner.state_dirty = true;
        fx.materialize = true;
    }
    for item in items {
        inner.gauge.grow(item.data.len());
        enqueue(inner, fx, item);
    }
}

/// Which of `items` integrate into `base`, in any order among themselves:
/// all at once when they can, otherwise by rounds that each add every
/// update integrating with `base` and those already added.
fn integrating(base: &[u8], items: &[Queued]) -> Vec<bool> {
    let all: Vec<&Queued> = items.iter().collect();
    if integrates(base, &all) {
        return vec![true; items.len()];
    }
    let mut ok = vec![false; items.len()];
    loop {
        let mut progress = false;
        for i in 0..items.len() {
            if ok[i] {
                continue;
            }
            let with: Vec<&Queued> = items
                .iter()
                .enumerate()
                .filter(|(j, _)| ok[*j] || *j == i)
                .map(|(_, q)| q)
                .collect();
            if integrates(base, &with) {
                ok[i] = true;
                progress = true;
            }
        }
        if !progress {
            return ok;
        }
    }
}

/// Whether `base` and `updates` together leave nothing pending.
fn integrates(base: &[u8], updates: &[&Queued]) -> bool {
    let copy = tentaflow_richdoc::new_ydoc(None);
    let mut txn = copy.transact_mut();
    let Some(base) = Update::decode_v1(base).ok() else {
        return false;
    };
    if txn.apply_update(base).is_err() {
        return false;
    }
    for q in updates {
        let applied = Update::decode_v1(&q.data).is_ok_and(|u| txn.apply_update(u).is_ok());
        if !applied {
            return false;
        }
    }
    !txn.has_missing_updates()
}

/// Queues an accepted update for the room's batch.
/// Queues the updates held for a missing one, in their order, once the
/// document misses nothing: after a client update or a stored row filled
/// the gap.
fn release_held(inner: &mut RoomInner, fx: &mut Effects) {
    let held = std::mem::take(&mut inner.held);
    inner.held_bytes = 0;
    for h in held {
        enqueue(inner, fx, h);
    }
}

fn enqueue(inner: &mut RoomInner, fx: &mut Effects, item: Queued) {
    let first = inner.queue.is_empty();
    inner.queue_bytes += item.data.len();
    inner.queue.push(item);
    if inner.queue_bytes >= BATCH_MAX_BYTES {
        fx.flush_now = true;
    } else if first {
        fx.flush_later = true;
    }
}

/// `Hello` for a participant: the state vector, and the whole state when it
/// fits one frame.
fn hello(doc: &Doc, gauge: &Gauge, epoch: u64, handle: &Handle) -> CollabFrame {
    use tentaflow_sdk_spec::protocol::collab::COLLAB_FRAME_MAX_BYTES;
    let txn = doc.transact();
    let state_vector = yrs::updates::encoder::Encode::encode_v1(&txn.state_vector());
    // A Join will encode a large document against the browser's vector.
    // Avoid encoding it once just to discard it while holding the room lock.
    // After any unmeasured change the previous size is no longer exact.
    let available =
        COLLAB_FRAME_MAX_BYTES.saturating_sub(state_vector.len() + handle.room.doc_id.len() + 1024);
    let state = (gauge.updates != 0 || gauge.state <= available)
        .then(|| txn.encode_state_as_update_v1(&StateVector::default()))
        .filter(|bytes| bytes.len() <= available);
    CollabFrame::Hello {
        handle: handle.id,
        doc_id: handle.room.doc_id.clone(),
        access: handle.access().unwrap_or(CollabAccess::Read),
        client_id: handle.client_id(),
        state_vector,
        state,
        epoch,
    }
}

fn close_reason(refusal: Refusal) -> CollabCloseReason {
    match refusal {
        Refusal::TooLarge => CollabCloseReason::TooLarge,
        Refusal::Malformed | Refusal::ForeignClient => CollabCloseReason::Invalid,
    }
}

/// Canonical markdown of a document body and its SHA-256: what the addon's
/// view holds and `base_sha256` names.
pub fn markdown_of<T: ReadTxn>(txn: &T) -> Result<(String, Hash32), CollabError> {
    let (_, doc) = tentaflow_richdoc::from_ydoc(txn).map_err(|_| CollabError::Unreadable)?;
    let md = tentaflow_richdoc::serialize(&doc);
    let sha = Hash32(Sha256::digest(md.as_bytes()).into());
    Ok((md, sha))
}
