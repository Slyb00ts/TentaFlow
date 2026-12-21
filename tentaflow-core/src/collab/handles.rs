// =============================================================================
// File: collab/handles.rs - collab handles and the connections they live on.
//       A handle binds (user, connection, panel, document, access, client
//       id); it is minted by `collab_open_v1` (origin `Addon`) or by a
//       browser `Open` (origin `Browser`) and dies with its connection, its
//       panel, a revoke or the release of its room. Every connection has its
//       own bounded `CollabOutbox`, separate from the UI outbox, with a
//       ledger of the control frames the browser cannot do without
//       (`Opened`, `OpenRefused`, `Hello`, `Closed`): an overflow drops the
//       backlog, queues those again from the ledger and one `Resync` per
//       other handle. Bulk batches (the pieces of a sync or of one large Core
//       write) are counted apart from regular frames, by an explicit kind
//       and never by their size. `BrowserOpens` is the per-connection
//       registry of browser opens and the mirror of the panels the UI
//       session committed (lock `O`, taken under the session lock `S` and
//       before any room lock).
// Example: let outbox = service.register_connection(conn_id, &user_id);
// =============================================================================

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Mutex, MutexGuard, RwLock};
use tentaflow_sdk_spec::protocol::collab::COLLAB_FRAME_MAX_BYTES;
use tentaflow_sdk_spec::{CollabAccess, CollabCloseReason, CollabFrame};

use super::validate::PartAssembler;
use super::RoomKey;

/// Frames queued for one connection before an overflow reset.
pub const OUTBOX_MAX_FRAMES: usize = 256;

/// How long a registered handle may wait for Core to confirm its access
/// (`hooks::confirm_handle`) before it is closed.
pub const CONFIRM_DEADLINE: Duration = Duration::from_secs(15);

/// Bytes of regular frames queued for one connection before an overflow
/// reset: room for a few of the largest client updates (4 MiB) in flight.
pub const OUTBOX_MAX_BYTES: usize = 12 * 1024 * 1024;
/// The largest state difference a `Join` is answered with; a larger one
/// closes the handle (`TooLarge`) instead of filling the connection.
pub const SYNC_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Bytes of bulk batches queued for one connection, apart from the regular
/// frames. What is enforced is this byte sum: it holds two batches of the
/// largest size with their framing, or any number of smaller ones within it;
/// a batch that would pass it overflows the outbox.
pub const OUTBOX_BULK_MAX_BYTES: usize = 2 * SYNC_MAX_BYTES + SYNC_MAX_BYTES / 8;
/// Open handles one connection may hold.
pub const MAX_HANDLES_PER_CONNECTION: usize = 32;
/// Control frames one connection may owe the browser at once (answers to
/// `Open` and the `Hello` / `Closed` of its handles, queued or dropped by an
/// overflow and not yet taken by the socket). Past it the connection closes
/// with [`COLLAB_CONTROL_CLOSE_CODE`] and the browser reconnects.
pub const COLLAB_CONTROL_MAX: usize = 64;
/// WebSocket close code of a connection whose control ledger overflowed.
pub const COLLAB_CONTROL_CLOSE_CODE: u16 = 4009;
pub const COLLAB_CONTROL_CLOSE_REASON: &str = "collab_control_overflow";
/// Browser opens one connection may have waiting for publication.
pub const OPENS_PENDING_MAX: usize = 8;
/// Browser opens per second one connection may send, refusals included...
const OPEN_RATE_PER_SEC: f64 = 20.0;
/// ...and how many it may send at once.
const OPEN_BURST: f64 = 40.0;

/// Connections closed because their control ledger overflowed (metric).
static CONTROL_OVERFLOWS: AtomicU64 = AtomicU64::new(0);

/// Connections closed with [`COLLAB_CONTROL_CLOSE_CODE`] since start.
pub fn control_overflow_total() -> u64 {
    CONTROL_OVERFLOWS.load(Ordering::Relaxed)
}

/// One panel epoch of one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelRef {
    pub addon_id: String,
    pub panel_id: String,
    pub epoch: u64,
}

/// Who asked for a handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// `collab_open_v1` of a UI call of this panel: the addon passes the
    /// handle to the browser through its state.
    Addon(PanelRef),
    /// A browser `Open` of this panel: the handle is announced by `Opened`
    /// once Core published it, and never exists for the browser before.
    Browser { request_id: u32, panel: PanelRef },
}


const ACCESS_NONE: u8 = 0;
const ACCESS_READ: u8 = 1;
const ACCESS_WRITE: u8 = 2;

fn access_bits(access: Option<CollabAccess>) -> u8 {
    match access {
        None => ACCESS_NONE,
        Some(CollabAccess::Read) => ACCESS_READ,
        Some(CollabAccess::Write) => ACCESS_WRITE,
    }
}

fn access_of(bits: u8) -> Option<CollabAccess> {
    match bits {
        ACCESS_READ => Some(CollabAccess::Read),
        ACCESS_WRITE => Some(CollabAccess::Write),
        _ => None,
    }
}

/// The lower of two accesses (`None` = no access).
pub fn min_access(a: Option<CollabAccess>, b: Option<CollabAccess>) -> Option<CollabAccess> {
    access_of(access_bits(a).min(access_bits(b)))
}

/// A participant's capability on one document.
#[derive(Debug)]
pub struct Handle {
    pub id: u64,
    pub user_id: String,
    pub name: String,
    pub tone: u8,
    pub connection_id: u64,
    pub room: RoomKey,
    pub origin: Origin,
    /// The authority owns the room. A proxy handle never joins a local copy.
    pub(super) relay: Option<super::authority::Relay>,
    /// The authenticated remote actor of a handle served on this authority.
    pub(super) authority: OnceLock<Arc<super::authority::Grant>>,
    /// The access the open asked for.
    pub requested: CollabAccess,
    /// The most a browser handle may be granted: `requested`, lowered by an
    /// access check that ran before its publication. Changed under `gate`.
    ceiling: AtomicU8,
    /// The access the handle holds: `requested` for an addon handle,
    /// `min(allowed, ceiling)` for a browser handle once published, none
    /// before. Changed under `gate`.
    granted: AtomicU8,
    /// A browser handle was announced by `Opened`; an addon handle counts as
    /// published from the start (the addon handed it out itself).
    published: AtomicBool,
    /// The client id the browser inserts under; replaced by
    /// [`Handle::renew_client`] whenever the tab builds its copy anew.
    client_id: AtomicU64,
    /// Client ids this handle may insert under: its own, plus the one of an
    /// earlier session of the same user and document accepted on `Join`.
    clients: Mutex<Vec<u64>>,
    /// The tab drops its copy (`Reset`, `NoteFull`): the structs of the
    /// current client id come back to it from Core, and a copy that went on
    /// under that id would repeat a (client, clock) pair Core already holds,
    /// an edit Core takes for a duplicate. The next `Hello` carries a new id.
    needs_client: AtomicBool,
    closed: AtomicBool,
    /// Confirmed against the addon's current access (`hooks::confirm_handle`):
    /// until then the handle gets nothing of the document and its frames
    /// are ignored.
    active: AtomicBool,
    /// When the handle was registered: one Core has not confirmed within
    /// [`CONFIRM_DEADLINE`] is closed, never left pending.
    pub opened_at: Instant,
    /// The room stored an update of this handle: its client id in the
    /// store is its own, not another node's that happens to be equal.
    stored: AtomicBool,
    /// The room refused an update of this handle (the note is full): its
    /// later updates build on that one and are dropped until it joins again.
    refusing: AtomicBool,
    /// Held by `close` and by [`Handle::while_open`], so a task's reply is
    /// published before the handle closes or not at all.
    gate: Mutex<()>,
}

impl Handle {
    pub fn new(
        id: u64,
        user_id: String,
        name: String,
        connection_id: u64,
        room: RoomKey,
        origin: Origin,
        requested: CollabAccess,
        client_id: u64,
    ) -> Self {
        let browser = matches!(origin, Origin::Browser { .. });
        Self {
            id,
            tone: super::presence::tone_of(&user_id),
            user_id,
            name,
            connection_id,
            room,
            origin,
            relay: None,
            authority: OnceLock::new(),
            requested,
            ceiling: AtomicU8::new(access_bits(Some(requested))),
            granted: AtomicU8::new(if browser {
                ACCESS_NONE
            } else {
                access_bits(Some(requested))
            }),
            published: AtomicBool::new(!browser),
            client_id: AtomicU64::new(client_id),
            clients: Mutex::new(vec![client_id]),
            needs_client: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            active: AtomicBool::new(false),
            opened_at: Instant::now(),
            stored: AtomicBool::new(false),
            refusing: AtomicBool::new(false),
            gate: Mutex::new(()),
        }
    }

    pub fn can_write(&self) -> bool {
        self.access() == Some(CollabAccess::Write)
    }

    /// The access the handle holds (`None` for a browser handle not
    /// published yet).
    pub fn access(&self) -> Option<CollabAccess> {
        access_of(self.granted.load(Ordering::Acquire))
    }

    pub fn ceiling(&self) -> Option<CollabAccess> {
        access_of(self.ceiling.load(Ordering::Acquire))
    }

    /// A browser handle `Opened` has not announced yet: nothing about it
    /// reaches the browser but the answer to its `Open`.
    pub fn is_unpublished_browser(&self) -> bool {
        matches!(self.origin, Origin::Browser { .. }) && !self.published.load(Ordering::Acquire)
    }

    /// Lowers the ceiling of a browser handle not published yet to `Read`;
    /// `false` when it is closed or already published (the caller then
    /// compares with the granted access).
    pub fn lower_ceiling(&self) -> bool {
        let _gate = self.gate.lock();
        if self.is_closed() || !self.is_unpublished_browser() {
            return false;
        }
        self.ceiling
            .fetch_min(access_bits(Some(CollabAccess::Read)), Ordering::AcqRel);
        true
    }

    /// Takes the gate for a publication: the caller decides under it and
    /// queues `Opened` before releasing it, so a close of the handle (which
    /// takes the gate) queues its `Closed` after them.
    pub(super) fn lock_gate(&self) -> MutexGuard<'_, ()> {
        self.gate.lock()
    }

    /// Marks the handle closed while the caller holds its gate; `true` for
    /// the call that closed it.
    pub(super) fn close_gated(&self, _gate: &MutexGuard<'_, ()>) -> bool {
        if let Some(relay) = &self.relay {
            relay.cancel();
        }
        !self.closed.swap(true, Ordering::AcqRel)
    }

    /// Publishes a browser handle under its gate with the access granted.
    pub(super) fn publish_gated(&self, _gate: &MutexGuard<'_, ()>, granted: CollabAccess) {
        self.granted
            .store(access_bits(Some(granted)), Ordering::Release);
        self.published.store(true, Ordering::Release);
        self.active.store(true, Ordering::Release);
    }

    pub fn client_id(&self) -> u64 {
        self.client_id.load(Ordering::Acquire)
    }

    /// Whether the next `Hello` of this handle must carry a new client id.
    pub fn needs_client(&self) -> bool {
        self.needs_client.load(Ordering::Acquire)
    }

    pub fn mark_needs_client(&self) {
        self.needs_client.store(true, Ordering::Release);
    }

    /// Gives the handle the new client id `client_id` (issued and registered
    /// by the service); nothing is stored under it yet. The tab inserts only
    /// under the new id from its next `Hello` on. The earlier ids stay
    /// allowed (the most recent ones, within the same bound) for updates
    /// already on their way, which continue those ids' own clocks.
    pub fn renew_client(&self, client_id: u64) {
        let mut clients = self.clients.lock();
        clients.retain(|&c| c != client_id);
        clients.insert(0, client_id);
        clients.truncate(4);
        self.client_id.store(client_id, Ordering::Release);
        self.stored.store(false, Ordering::Release);
        self.needs_client.store(false, Ordering::Release);
    }

    pub fn allowed_clients(&self) -> Vec<u64> {
        self.clients.lock().clone()
    }

    /// Accepts the client id of an earlier session (bounded: a reconnecting
    /// tab brings at most `1 + COLLAB_PRIOR_CLIENTS_MAX`).
    pub fn accept_prior_client(&self, client_id: u64) {
        let mut clients = self.clients.lock();
        if !clients.contains(&client_id) && clients.len() < 4 {
            clients.push(client_id);
        }
    }

    /// Whether updates of this handle are dropped until its next `Join`.
    pub fn is_refusing(&self) -> bool {
        self.refusing.load(Ordering::Acquire)
    }

    pub fn set_refusing(&self, refusing: bool) {
        self.refusing.store(refusing, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn mark_stored(&self) {
        self.stored.store(true, Ordering::Release);
    }

    pub fn has_stored(&self) -> bool {
        self.stored.load(Ordering::Acquire)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Marks the handle confirmed; `false` when it closed meanwhile. Under
    /// the gate, so a `close` either comes first or after the activation.
    pub fn activate(&self) -> bool {
        let _gate = self.gate.lock();
        if self.is_closed() {
            return false;
        }
        self.active.store(true, Ordering::Release);
        true
    }

    /// Marks the handle closed; `true` for the call that closed it. Waits
    /// for a running [`Handle::while_open`], whose effect therefore comes
    /// before the handle's `Closed`.
    pub fn close(&self) -> bool {
        let gate = self.gate.lock();
        self.close_gated(&gate)
    }

    /// Holds the handle open while the returned guard lives (`close` waits
    /// for it); `None` when it is closed. The holder must take no room lock.
    pub fn hold_open(&self) -> Option<parking_lot::MutexGuard<'_, ()>> {
        let gate = self.gate.lock();
        (!self.is_closed()).then_some(gate)
    }

    /// Runs `f` unless the handle is closed, excluding `close` meanwhile.
    /// `f` must be short and take no room lock: `close` runs under one.
    pub fn while_open<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let _gate = self.gate.lock();
        if self.is_closed() {
            return None;
        }
        Some(f())
    }
}

/// Every open handle, by id and by connection.
#[derive(Default)]
pub struct HandleRegistry {
    inner: RwLock<HandleIndex>,
}

#[derive(Default)]
struct HandleIndex {
    by_id: HashMap<u64, Arc<Handle>>,
    by_connection: HashMap<u64, HashSet<u64>>,
}

impl HandleRegistry {
    pub fn get(&self, id: u64) -> Option<Arc<Handle>> {
        self.inner.read().by_id.get(&id).cloned()
    }

    pub fn contains(&self, id: u64) -> bool {
        self.inner.read().by_id.contains_key(&id)
    }

    /// Whether the connection holds as many handles as it may.
    pub fn connection_full(&self, connection_id: u64) -> bool {
        self.inner
            .read()
            .by_connection
            .get(&connection_id)
            .is_some_and(|set| set.len() >= MAX_HANDLES_PER_CONNECTION)
    }

    /// Adds a handle unless its connection is at its limit.
    pub fn insert(&self, handle: Arc<Handle>) -> bool {
        let mut index = self.inner.write();
        if index.by_id.contains_key(&handle.id) {
            return false;
        }
        let set = index.by_connection.entry(handle.connection_id).or_default();
        if set.len() >= MAX_HANDLES_PER_CONNECTION {
            return false;
        }
        set.insert(handle.id);
        index.by_id.insert(handle.id, handle);
        true
    }

    pub fn remove(&self, id: u64) -> Option<Arc<Handle>> {
        let mut index = self.inner.write();
        let handle = index.by_id.remove(&id)?;
        if let Some(set) = index.by_connection.get_mut(&handle.connection_id) {
            set.remove(&id);
            if set.is_empty() {
                index.by_connection.remove(&handle.connection_id);
            }
        }
        Some(handle)
    }

    pub(super) fn relays(&self, predicate: impl Fn(&Handle) -> bool) -> Vec<Arc<Handle>> {
        self.inner
            .read()
            .by_id
            .values()
            .filter(|h| h.relay.is_some() && predicate(h))
            .cloned()
            .collect()
    }

    pub fn of_connection(&self, connection_id: u64) -> Vec<u64> {
        self.inner
            .read()
            .by_connection
            .get(&connection_id)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }
}


/// Result of offering a message to an outbox.
#[derive(Debug, PartialEq, Eq)]
pub enum OutboxPush {
    Queued,
    /// The queue was full; the caller rebuilds it from the ledger
    /// ([`CollabOutbox::rebuild`]).
    Overflow,
    Closed,
}

/// How a batch is counted by an outbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxKind {
    /// Frames of the ordinary traffic, against the regular limits.
    Regular,
    /// The pieces of a sync or of one large Core write, against
    /// [`OUTBOX_BULK_MAX_BYTES`].
    Bulk,
}

/// What a queued frame settles in the ledger once the socket takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Debt {
    None,
    /// The answer to the browser's `Open` with this request id.
    Response(u32),
    /// The slot of a handle at this version.
    Slot(u64, u64),
}

/// The control frame a handle's slot owes.
#[derive(Debug, Clone, Copy)]
enum SlotDebt {
    Hello,
    Closed(CollabCloseReason),
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    version: u64,
    debt: SlotDebt,
}

struct Entry {
    bytes: Vec<u8>,
    bulk: bool,
    debt: Debt,
}

struct OutboxInner {
    queue: VecDeque<Entry>,
    /// Bytes and frames of the regular part of the queue.
    bytes: usize,
    frames: usize,
    /// Bytes of queued bulk batches.
    bulk_bytes: usize,
    /// `msg` of the next split message.
    next_msg: u32,
    closed: bool,
    /// Why the connection must close, for the socket that drains it.
    close_code: Option<(u16, &'static str)>,
    /// Ledger: answers to `Open` not yet taken by the socket, in the order
    /// they were queued, with their encoded frames.
    responses: VecDeque<(u32, Vec<u8>)>,
    /// Ledger: the `Hello` or `Closed` each handle is owed. Kept until the
    /// frame of the same version leaves, also once the handle is gone from
    /// the registry.
    slots: HashMap<u64, Slot>,
    /// Handles the browser learned of on this connection (`Opened` or
    /// `Hello` queued): only their `Closed` is owed.
    greeted: HashSet<u64>,
    next_version: u64,
    /// Handles whose owed `Hello` an overflow dropped, with the slot version
    /// it was owed at; greeted again by one task per connection.
    rehello: HashMap<u64, u64>,
    rehello_running: bool,
}

impl OutboxInner {
    fn clear(&mut self) {
        self.queue.clear();
        self.bytes = 0;
        self.frames = 0;
        self.bulk_bytes = 0;
    }

    fn debts(&self) -> usize {
        self.responses.len() + self.slots.len()
    }

    /// Records what `frame` owes the browser before it is queued (or
    /// dropped by an overflow): the ledger, not the queue, is what a
    /// rebuild restores.
    fn record(&mut self, frame: &CollabFrame) -> Debt {
        match frame {
            CollabFrame::Opened {
                request_id, handle, ..
            } => {
                let Ok(bytes) = minicbor::to_vec(frame) else {
                    return Debt::None;
                };
                self.responses.push_back((*request_id, bytes));
                self.greeted.insert(*handle);
                Debt::Response(*request_id)
            }
            CollabFrame::OpenRefused { request_id, .. } => {
                let Ok(bytes) = minicbor::to_vec(frame) else {
                    return Debt::None;
                };
                self.responses.push_back((*request_id, bytes));
                Debt::Response(*request_id)
            }
            CollabFrame::Hello { handle, .. } => {
                let version = self.take_version();
                self.slots.insert(
                    *handle,
                    Slot {
                        version,
                        debt: SlotDebt::Hello,
                    },
                );
                self.greeted.insert(*handle);
                Debt::Slot(*handle, version)
            }
            // A `Closed` answering a number the connection does not hold (a
            // browser mistake, `NotFound`) is lost at no cost; one ending a
            // handle the browser knows is owed, whatever its reason (a refused
            // first write of a draft ends it with `NotFound` too).
            CollabFrame::Closed { handle, reason }
                if self.greeted.contains(handle) || self.slots.contains_key(handle) =>
            {
                let version = self.take_version();
                self.slots.insert(
                    *handle,
                    Slot {
                        version,
                        debt: SlotDebt::Closed(*reason),
                    },
                );
                self.rehello.remove(handle);
                self.greeted.remove(handle);
                Debt::Slot(*handle, version)
            }
            _ => Debt::None,
        }
    }

    fn take_version(&mut self) -> u64 {
        self.next_version += 1;
        self.next_version
    }

    /// A frame of the ledger left for the socket: its debt is paid unless a
    /// newer one replaced it meanwhile.
    fn settle(&mut self, debt: Debt) {
        match debt {
            Debt::None => {}
            Debt::Response(request_id) => {
                if let Some(pos) = self.responses.iter().position(|(r, _)| *r == request_id) {
                    self.responses.remove(pos);
                }
            }
            Debt::Slot(handle, version) => {
                if self.slots.get(&handle).is_some_and(|s| s.version == version) {
                    self.slots.remove(&handle);
                }
            }
        }
    }

    /// Queues a frame past the limits (a rebuild: what it queues is bounded
    /// by the ledger and the connection's handles).
    fn force(&mut self, bytes: Vec<u8>, debt: Debt) {
        self.bytes += bytes.len();
        self.frames += 1;
        self.queue.push_back(Entry {
            bytes,
            bulk: false,
            debt,
        });
    }

    fn push(&mut self, batch: &[CollabFrame], kind: OutboxKind) -> OutboxPush {
        if self.closed {
            return OutboxPush::Closed;
        }
        let mut frames: Vec<(Vec<u8>, Debt)> = Vec::new();
        for frame in batch {
            let Ok(encoded) = minicbor::to_vec(frame) else {
                tracing::warn!(kind = frame.kind(), "collab outbox: frame encode failed");
                continue;
            };
            let debt = self.record(frame);
            if encoded.len() <= COLLAB_FRAME_MAX_BYTES {
                frames.push((encoded, debt));
                continue;
            }
            let msg = self.next_msg;
            self.next_msg = self.next_msg.wrapping_add(1).max(1);
            match CollabFrame::split_into_parts(&encoded, msg) {
                Some(parts) => {
                    // The debt is paid when the last part leaves.
                    let parts: Vec<Vec<u8>> = parts
                        .iter()
                        .filter_map(|part| minicbor::to_vec(part).ok())
                        .collect();
                    let last = parts.len().saturating_sub(1);
                    frames.extend(parts.into_iter().enumerate().map(|(i, part)| {
                        (part, if i == last { debt } else { Debt::None })
                    }));
                }
                None => tracing::warn!(
                    kind = frame.kind(),
                    bytes = encoded.len(),
                    "collab outbox: frame too large to split"
                ),
            }
        }
        if self.debts() > COLLAB_CONTROL_MAX {
            self.close_for_control();
            return OutboxPush::Closed;
        }
        let bytes: usize = frames.iter().map(|(f, _)| f.len()).sum();
        let bulk = kind == OutboxKind::Bulk;
        if bulk {
            if self.bulk_bytes + bytes > OUTBOX_BULK_MAX_BYTES {
                return OutboxPush::Overflow;
            }
            self.bulk_bytes += bytes;
        } else {
            if self.frames + frames.len() > OUTBOX_MAX_FRAMES
                || self.bytes + bytes > OUTBOX_MAX_BYTES
            {
                return OutboxPush::Overflow;
            }
            self.bytes += bytes;
            self.frames += frames.len();
        }
        self.queue.extend(
            frames
                .into_iter()
                .map(|(bytes, debt)| Entry { bytes, bulk, debt }),
        );
        OutboxPush::Queued
    }

    fn close_for_control(&mut self) {
        self.closed = true;
        self.clear();
        self.close_code = Some((COLLAB_CONTROL_CLOSE_CODE, COLLAB_CONTROL_CLOSE_REASON));
        CONTROL_OVERFLOWS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            limit = COLLAB_CONTROL_MAX,
            "collab outbox: control ledger overflow, connection closed"
        );
    }
}

/// Ordered, bounded queue of encoded `CollabFrame`s for one connection,
/// drained onto its socket as `MessageBody::CollabEnvelope`.
pub struct CollabOutbox {
    inner: Mutex<OutboxInner>,
    notify: tokio::sync::Notify,
}

impl CollabOutbox {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(OutboxInner {
                queue: VecDeque::new(),
                bytes: 0,
                frames: 0,
                bulk_bytes: 0,
                next_msg: 1,
                closed: false,
                close_code: None,
                responses: VecDeque::new(),
                slots: HashMap::new(),
                greeted: HashSet::new(),
                next_version: 0,
                rehello: HashMap::new(),
                rehello_running: false,
            }),
            notify: tokio::sync::Notify::new(),
        })
    }

    /// Queues one regular frame, as `Part` frames when it exceeds the frame
    /// limit. All parts of a message enter together or not at all.
    pub fn push(&self, frame: &CollabFrame) -> OutboxPush {
        self.push_batch(std::slice::from_ref(frame), OutboxKind::Regular)
    }

    /// Queues frames that belong together all or none, each as `Part` frames
    /// when it exceeds the frame limit, counted as `kind` says. A bulk batch
    /// counted against the regular limits would overflow the queue on every
    /// frame that follows it, and each overflow would make the browser join
    /// and receive it again. The control frames among them are recorded in
    /// the ledger first, also when the batch overflows.
    pub fn push_batch(&self, batch: &[CollabFrame], kind: OutboxKind) -> OutboxPush {
        let pushed = self.inner.lock().push(batch, kind);
        self.notify.notify_one();
        pushed
    }

    /// Records the control frames of a batch an overflow made the caller
    /// skip, so the rebuild restores them.
    pub fn note_skipped(&self, batch: &[CollabFrame]) {
        let mut inner = self.inner.lock();
        if inner.closed {
            return;
        }
        for frame in batch {
            inner.record(frame);
        }
        if inner.debts() > COLLAB_CONTROL_MAX {
            inner.close_for_control();
            drop(inner);
            self.notify.notify_one();
        }
    }

    /// Rebuilds the queue after an overflow from the ledger alone (takes no
    /// other lock, so it may run under a handle's gate): the backlog goes,
    /// the owed answers are queued again in their order and the owed
    /// `Closed` frames with their current versions; the handles owed a
    /// `Hello` wait for the rehello task, and every other handle of `live`
    /// the browser knows of gets `Resync`. `true` when the caller must start the rehello task.
    pub fn rebuild(&self, live: &[u64]) -> bool {
        let start = {
            let mut inner = self.inner.lock();
            if inner.closed {
                return false;
            }
            inner.clear();
            let responses: Vec<(u32, Vec<u8>)> = inner.responses.iter().cloned().collect();
            for (request_id, bytes) in responses {
                inner.force(bytes, Debt::Response(request_id));
            }
            let slots: Vec<(u64, Slot)> = inner.slots.iter().map(|(h, s)| (*h, *s)).collect();
            for (handle, slot) in slots {
                match slot.debt {
                    SlotDebt::Closed(reason) => {
                        if let Ok(bytes) = minicbor::to_vec(CollabFrame::Closed { handle, reason })
                        {
                            inner.force(bytes, Debt::Slot(handle, slot.version));
                        }
                    }
                    SlotDebt::Hello => {
                        inner.rehello.insert(handle, slot.version);
                    }
                }
            }
            for &handle in live {
                // Only a handle the browser already learned of (its `Opened`
                // or `Hello` recorded under this lock) is told to join again:
                // a publication between its flag and its `Opened` must not
                // see `Resync` ahead of `Opened`.
                if inner.slots.contains_key(&handle) || !inner.greeted.contains(&handle) {
                    continue;
                }
                if let Ok(bytes) = minicbor::to_vec(CollabFrame::Resync { handle }) {
                    inner.force(bytes, Debt::None);
                }
            }
            let start = !inner.rehello.is_empty() && !inner.rehello_running;
            if start {
                inner.rehello_running = true;
            }
            start
        };
        self.notify.notify_one();
        start
    }

    /// The handles the rehello task greets next, with the slot versions they
    /// were owed at. Empty when there is nothing left, which also ends the
    /// task: the next rebuild that needs one starts a new task.
    pub fn take_rehello(&self) -> Vec<(u64, u64)> {
        let mut inner = self.inner.lock();
        let entries: Vec<(u64, u64)> = inner.rehello.drain().collect();
        if entries.is_empty() {
            inner.rehello_running = false;
        }
        entries
    }

    /// Queues a fresh `Hello` (and the state, only when it fits) for a
    /// handle still owed the `Hello` of slot `version`; anything else
    /// replaced that debt meanwhile and nothing is queued.
    pub fn push_rehello(
        &self,
        handle: u64,
        version: u64,
        hello: CollabFrame,
        state: Option<CollabFrame>,
    ) -> OutboxPush {
        let pushed = {
            let mut inner = self.inner.lock();
            if inner.closed {
                return OutboxPush::Closed;
            }
            let owed = inner
                .slots
                .get(&handle)
                .is_some_and(|s| s.version == version && matches!(s.debt, SlotDebt::Hello));
            if !owed {
                return OutboxPush::Queued;
            }
            let pushed = inner.push(std::slice::from_ref(&hello), OutboxKind::Regular);
            if pushed == OutboxPush::Queued {
                if let Some(state) = state {
                    // The browser joins after `Hello` and gets what it
                    // misses then.
                    let _ = inner.push(std::slice::from_ref(&state), OutboxKind::Regular);
                }
            }
            pushed
        };
        self.notify.notify_one();
        pushed
    }

    /// A handle left the connection: it is no longer greeted, and the
    /// `Hello` it was owed (queued or dropped by an overflow) is owed no
    /// more. An owed `Closed` stays until it leaves.
    pub fn forget(&self, handle_id: u64) {
        let mut inner = self.inner.lock();
        inner.greeted.remove(&handle_id);
        inner.rehello.remove(&handle_id);
        if inner
            .slots
            .get(&handle_id)
            .is_some_and(|s| matches!(s.debt, SlotDebt::Hello))
        {
            inner.slots.remove(&handle_id);
        }
    }

    pub fn close(&self) {
        {
            let mut inner = self.inner.lock();
            inner.closed = true;
            inner.clear();
        }
        self.notify.notify_one();
    }

    /// The WebSocket close code and reason the connection must end with,
    /// once the outbox closed for one.
    pub fn close_code(&self) -> Option<(u16, &'static str)> {
        self.inner.lock().close_code
    }

    pub fn pop(&self) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock();
        let entry = inner.queue.pop_front()?;
        if entry.bulk {
            inner.bulk_bytes -= entry.bytes.len();
        } else {
            inner.bytes -= entry.bytes.len();
            inner.frames -= 1;
        }
        inner.settle(entry.debt);
        Some(entry.bytes)
    }

    /// Waits for the next encoded frame. `None` once the outbox is closed.
    pub async fn next(&self) -> Option<Vec<u8>> {
        loop {
            if let Some(bytes) = self.pop() {
                return Some(bytes);
            }
            if self.inner.lock().closed {
                return None;
            }
            // Single consumer: `notify_one` stores a permit when nobody
            // waits, so a push between the check and this await is kept.
            self.notify.notified().await;
        }
    }

    #[cfg(test)]
    pub fn drain(&self) -> Vec<CollabFrame> {
        std::iter::from_fn(|| self.pop())
            .map(|bytes| minicbor::decode(&bytes).expect("queued frame decodes"))
            .collect()
    }

    #[cfg(test)]
    pub fn debts(&self) -> usize {
        self.inner.lock().debts()
    }
}

/// How a browser `Open` is taken for consideration.
#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Admitted,
    /// Not above the highest request id seen: a repeat, ignored.
    Stale,
    /// The rate bucket is empty.
    RateLimited,
}

/// An `Open` waiting for its publication.
#[derive(Debug, Clone)]
pub struct PendingOpen {
    pub handle_id: u64,
    pub panel: PanelRef,
}

/// One panel of the mirror: its current epoch, whether its shell is
/// committed, and the handles bound to it.
#[derive(Debug)]
struct MirrorPanel {
    epoch: u64,
    ready: bool,
    handles: HashSet<u64>,
}

/// What [`OpensInner::remove_panel`] took out of the registry.
pub struct RemovedPanel {
    pub pending: Vec<(u32, PendingOpen)>,
    pub handles: Vec<u64>,
}

/// Browser opens of one connection and the mirror of its committed panels.
pub struct OpensInner {
    high_request_id: u32,
    pending: HashMap<u32, PendingOpen>,
    panels: HashMap<(String, String), MirrorPanel>,
    tokens: f64,
    refilled: Instant,
}

pub type OpensGuard<'a> = MutexGuard<'a, OpensInner>;

/// Lock `O` of one connection: taken under the UI session lock, before any
/// room lock.
pub struct BrowserOpens {
    pub connection_id: u64,
    inner: Mutex<OpensInner>,
}

impl BrowserOpens {
    pub fn new(connection_id: u64) -> Arc<Self> {
        Arc::new(Self {
            connection_id,
            inner: Mutex::new(OpensInner {
                high_request_id: 0,
                pending: HashMap::new(),
                panels: HashMap::new(),
                tokens: OPEN_BURST,
                refilled: Instant::now(),
            }),
        })
    }

    pub fn lock(&self) -> OpensGuard<'_> {
        self.inner.lock()
    }
}

impl OpensInner {
    /// Takes an `Open` with `request_id` for consideration: it raises the
    /// highest id and costs a token whatever its answer will be.
    pub fn admit(&mut self, request_id: u32, now: Instant) -> Admission {
        if request_id <= self.high_request_id {
            return Admission::Stale;
        }
        self.high_request_id = request_id;
        let elapsed = now.saturating_duration_since(self.refilled).as_secs_f64();
        self.tokens = (self.tokens + elapsed * OPEN_RATE_PER_SEC).min(OPEN_BURST);
        self.refilled = now;
        if self.tokens < 1.0 {
            return Admission::RateLimited;
        }
        self.tokens -= 1.0;
        Admission::Admitted
    }

    /// Whether the panel is open at exactly this epoch: with its shell
    /// committed, or also while it opens when `accept_opening`.
    pub fn is_live(&self, panel: &PanelRef, accept_opening: bool) -> bool {
        self.panels
            .get(&(panel.addon_id.clone(), panel.panel_id.clone()))
            .is_some_and(|m| m.epoch == panel.epoch && (m.ready || accept_opening))
    }

    pub fn pending_full(&self) -> bool {
        self.pending.len() >= OPENS_PENDING_MAX
    }

    pub fn reserve(&mut self, request_id: u32, pending: PendingOpen) {
        self.pending.insert(request_id, pending);
    }

    pub fn pending(&self, request_id: u32) -> Option<&PendingOpen> {
        self.pending.get(&request_id)
    }

    pub fn take_pending(&mut self, request_id: u32) -> Option<PendingOpen> {
        self.pending.remove(&request_id)
    }

    /// Records a handle as bound to its panel, which closes it.
    pub fn bind(&mut self, panel: &PanelRef, handle_id: u64) {
        if let Some(m) = self
            .panels
            .get_mut(&(panel.addon_id.clone(), panel.panel_id.clone()))
            .filter(|m| m.epoch == panel.epoch)
        {
            m.handles.insert(handle_id);
        }
    }

    /// A handle left: no panel holds it any more.
    pub fn unbind(&mut self, handle_id: u64) {
        for m in self.panels.values_mut() {
            m.handles.remove(&handle_id);
        }
    }

    /// A `PanelOpen` was admitted under `epoch`: the panel opens, without
    /// a shell yet.
    pub fn panel_opening(&mut self, addon_id: &str, panel_id: &str, epoch: u64) {
        self.panels.insert(
            (addon_id.to_owned(), panel_id.to_owned()),
            MirrorPanel {
                epoch,
                ready: false,
                handles: HashSet::new(),
            },
        );
    }

    /// The shell of `epoch` is being committed: `true` and the panel is
    /// ready when it is opening at that epoch, `false` (refuse the shell)
    /// when the panel closed or opened again meanwhile.
    pub fn commit_ready(&mut self, addon_id: &str, panel_id: &str, epoch: u64) -> bool {
        match self
            .panels
            .get_mut(&(addon_id.to_owned(), panel_id.to_owned()))
        {
            Some(m) if m.epoch == epoch && !m.ready => {
                m.ready = true;
                true
            }
            _ => false,
        }
    }

    /// Takes a panel out of the mirror with what is bound to it.
    pub fn remove_panel(&mut self, addon_id: &str, panel_id: &str) -> Option<RemovedPanel> {
        let mirror = self
            .panels
            .remove(&(addon_id.to_owned(), panel_id.to_owned()))?;
        let ids: Vec<u32> = self
            .pending
            .iter()
            .filter(|(_, p)| p.panel.addon_id == addon_id && p.panel.panel_id == panel_id)
            .map(|(r, _)| *r)
            .collect();
        let mut pending: Vec<(u32, PendingOpen)> = ids
            .into_iter()
            .filter_map(|r| self.pending.remove(&r).map(|p| (r, p)))
            .collect();
        pending.sort_by_key(|(r, _)| *r);
        Some(RemovedPanel {
            pending,
            handles: mirror.handles.into_iter().collect(),
        })
    }
}

/// Decides whether a browser may open a document of an addon on its
/// connection and gives the store, org and (for remote SQL) the authority.
pub type OpenTarget = (
    Arc<super::CollabStoreDecl>,
    String,
    Option<super::authority::Remote>,
);
pub type OpenGate = Arc<dyn Fn(&str, &str) -> Result<OpenTarget, CollabCloseReason> + Send + Sync>;

/// The organization of the session behind a connection, `None` while it is
/// not resolved or the user has none. Set by the socket that registered the
/// connection.
pub type SessionOrg = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// The UI side of a collab connection: its opens registry, gate and the
/// organization of its session.
pub struct BrowserSide {
    pub opens: Arc<BrowserOpens>,
    pub gate: OpenGate,
    pub org: SessionOrg,
}

/// One authenticated dashboard connection that may hold collab handles.
pub struct CollabConnection {
    pub connection_id: u64,
    pub user_id: String,
    pub outbox: Arc<CollabOutbox>,
    pub parts: Mutex<PartAssembler>,
    /// Set once the UI session of the connection attached
    /// ([`super::CollabService::attach_browser`]); a connection without one
    /// opens no handle.
    pub browser: RwLock<Option<BrowserSide>>,
}

impl CollabConnection {
    pub fn opens(&self) -> Option<Arc<BrowserOpens>> {
        self.browser.read().as_ref().map(|b| b.opens.clone())
    }

    /// The organization of the session, `None` without a UI side or while
    /// it is not resolved.
    pub fn session_org(&self) -> Option<String> {
        let org = self.browser.read().as_ref().map(|b| b.org.clone())?;
        org()
    }
}
