// =============================================================================
// File: addon/ui_session.rs
// Per-connection UI session state for the addon CBOR binary protocol: open
// panels with process-unique epochs, slot/action declarations, the shell's
// templates and collections (with the collection cursor and item count each
// connection holds), the locale the panel was opened with, host-assigned
// state revisions, event topic patterns, credit-based flow control and the
// ordered per-connection UI outbox (`UiOutbox`) every message to the browser
// travels through. Also the call stamp (`UiCallStamp`) a UI-driven addon call
// carries, so host functions know whose screen the call is painting.
// Example:
//   let outbox = registry.register(connection_id, "user-uuid", false, session_org);
//   let (epoch, _) = registry.open_panel(connection_id, "notes", "main")?;
//   while let Some(bytes) = outbox.next_encoded().await { /* send */ }
// =============================================================================

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::{Mutex, MutexGuard, RwLock};
use tentaflow_sdk_spec::protocol::ui::bind::roots;
use tentaflow_sdk_spec::protocol::ui::collection::{
    CollectionCursor, CollectionDecl, CollectionDelta, DeltaContinuity, DeltaCursor,
};
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::protocol::ui::panel::{PanelError, PanelReset};
use tentaflow_sdk_spec::{
    Channel, Envelope, Flags, Priority, ProtocolVersion, SessionId, UiPayload,
};
use thiserror::Error;

use crate::collab::handles::BrowserOpens;
use crate::services::rbac::SessionOrgContext;

// =============================================================================
// Constants
// =============================================================================

/// Root state keys an addon never writes (§8.3): through a StatePatch, a slot
/// overlay, `PanelShell.initial_state` or a StateSnapshot. `__ui` belongs to
/// the browser (the addon gives defaults only in `PanelShell.ui`) and
/// `__item` is no state root at all, only a template's view of its item.
pub const RESERVED_STATE_ROOTS: &[&str] = &[
    roots::SYSTEM,
    roots::USER,
    roots::DRAFT,
    roots::OPTIMISTIC,
    roots::COMMITTED,
    roots::UI,
    roots::ITEM,
];

/// Slot id prefix reserved for shell-injected slots (§8.4). Addons must not
/// declare slots whose id starts with this prefix - those are managed by the
/// host shell.
pub const RESERVED_SLOT_PREFIX: &str = "__shell:";

/// Prefix of action params only Core may set (`__panel_epoch`, `__job_id`,
/// [`HOST_COMPLETION_PARAM`]). The browser's own `include_state` values use
/// the `__ui` state root and are the one exception (see
/// [`is_host_reserved_param`]).
pub const HOST_PARAM_PREFIX: &str = "__";

/// Param Core sets to `true` on every completion action it runs (a stream's
/// or a job's `on_complete`). The browser can never send it: Core drops every
/// host-reserved key from browser params before adding its own.
pub const HOST_COMPLETION_PARAM: &str = "__host_completion";

/// Longest locale tag a `PanelOpen` may record (`zh-hant-tw` fits).
pub const MAX_PANEL_LOCALE_BYTES: usize = 16;

/// Whether a browser action param key is reserved for Core: any `__` key
/// except the `__ui` state root and its dotted paths, which `include_state`
/// copies from the browser's own view state.
pub fn is_host_reserved_param(key: &str) -> bool {
    key.starts_with(HOST_PARAM_PREFIX)
        && key != roots::UI
        && !key
            .strip_prefix(roots::UI)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// A locale tag of BCP 47 shape: subtags of 1..=8 ASCII letters or digits
/// joined by single hyphens, at most [`MAX_PANEL_LOCALE_BYTES`].
pub fn is_panel_locale(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= MAX_PANEL_LOCALE_BYTES
        && tag.split('-').all(|sub| {
            (1..=8).contains(&sub.len()) && sub.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// Initial UI channel credits (§8.2 flow control).
const INITIAL_UI_CREDITS: u32 = 256;

/// Messages one connection may have waiting for its socket. A browser that
/// falls this far behind gets its panels reset instead of an ever-growing
/// queue: the addon re-renders them from scratch on the PanelOpen that
/// follows, which is cheaper than replaying a backlog the user never saw.
pub const UI_OUTBOX_CAPACITY: usize = 1024;

/// Bytes one connection's UI outbox may hold (encoded envelopes, host
/// answers and resets included)...
pub const UI_OUTBOX_MAX_BYTES: usize = 8 * 1024 * 1024;
/// ...of which this reserve only host answers may use: regular content past
/// `UI_OUTBOX_MAX_BYTES - UI_HOST_RESERVE_BYTES` overflows the queue.
pub const UI_HOST_RESERVE_BYTES: usize = 1024 * 1024;
/// Host answers kept past the capacity after an overflow (panel resets and
/// panel errors, after merging). Past it the connection closes with
/// [`UI_RETAINED_CLOSE`].
pub const UI_RETAINED_MAX: usize = 64;
/// WebSocket close of a connection whose host-answer reserve ran out.
pub const UI_OUTBOX_CLOSE: (u16, &str) = (4008, "ui_outbox_overflow");
/// WebSocket close of a connection that retained too many host answers.
pub const UI_RETAINED_CLOSE: (u16, &str) = (4010, "ui_retained_overflow");

/// Connections closed because the host-answer reserve ran out (metric
/// `ui_outbox_reserve_exhausted`).
static RESERVE_EXHAUSTED: AtomicU64 = AtomicU64::new(0);
/// Connections closed with [`UI_RETAINED_CLOSE`] (metric).
static RETAINED_OVERFLOWS: AtomicU64 = AtomicU64::new(0);

/// `ui_outbox_reserve_exhausted` since start.
pub fn reserve_exhausted_total() -> u64 {
    RESERVE_EXHAUSTED.load(Ordering::Relaxed)
}

/// Connections closed with [`UI_RETAINED_CLOSE`] since start.
pub fn retained_overflow_total() -> u64 {
    RETAINED_OVERFLOWS.load(Ordering::Relaxed)
}

/// Ephemeral keys remembered per open panel for cleanup on close. Keys beyond
/// this stay in the store and age out through its own LRU eviction.
const MAX_TRACKED_EPHEMERAL_KEYS: usize = 256;

/// Panels one connection may hold open. The page opens a handful; a client
/// inventing panel ids would otherwise grow the session and start an addon
/// render per id without bound.
pub const MAX_OPEN_PANELS_PER_CONNECTION: usize = 16;

/// Completed intents a session remembers with their completion order, so a
/// background call can be stamped with what had completed when it STARTED.
/// A call older than this history is not delivered to that connection.
const COMPLETION_HISTORY: usize = 64;

/// Process-wide order of intent completions (`SessionState::complete_intent`).
static COMPLETION_SEQ: AtomicU64 = AtomicU64::new(0);

/// A point in the completion order, taken when a background addon call
/// starts. Its messages are computed from data read after this point, so they
/// are based on the intents that had completed by then - not on one that
/// completed while the call was still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionMark(u64);

impl CompletionMark {
    pub fn now() -> Self {
        Self(COMPLETION_SEQ.load(Ordering::Acquire))
    }
}

/// One addon call, as Core tells the senders of a collection apart: the
/// windows of two senders may look the same on the wire, so continuity alone
/// cannot say whose chunk continues a reset. A call keeps its id from its
/// first message to its last, whatever worker it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallId(u64);

impl CallId {
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Basis of a background message for one connection (`SessionState::basis_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundBasis {
    /// The last intent of the connection completed before the mark, `None`
    /// when none had.
    Known(Option<u64>),
    /// The mark predates the remembered history: the message was computed
    /// before more than `COMPLETION_HISTORY` later answers and is not sent.
    Expired,
}

/// Reason of a `PanelReset` for a panel whose collection misses changes; the
/// browser reopens it and reports what it holds.
pub const COLLECTION_GAP: &str = "collection_gap";

/// Panel epochs are unique in the process, not per connection: an addon keys
/// per-tab state by epoch, and two tabs of one user must never share a key.
static NEXT_PANEL_EPOCH: AtomicU64 = AtomicU64::new(1);

fn allocate_panel_epoch() -> u64 {
    NEXT_PANEL_EPOCH.fetch_add(1, Ordering::Relaxed)
}

// =============================================================================
// TopicPattern - compiled event topic pattern
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopicPatternSegment {
    Literal(String),
    /// Matches exactly one segment.
    Wildcard,
}

/// Compiled event topic pattern. Segments are separated by `.` in the manifest
/// declaration; `*` is a single-segment wildcard. No runtime glob - the
/// pattern is pre-compiled at registration time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicPattern {
    pub segments: Vec<TopicPatternSegment>,
}

impl TopicPattern {
    /// Parse a dotted topic string into segments. `*` becomes `Wildcard`,
    /// everything else becomes `Literal`.
    pub fn parse(raw: &str) -> Self {
        let segments = raw
            .split('.')
            .map(|s| {
                if s == "*" {
                    TopicPatternSegment::Wildcard
                } else {
                    TopicPatternSegment::Literal(s.to_owned())
                }
            })
            .collect();
        Self { segments }
    }

    /// Checks whether this pattern matches a concrete topic represented as
    /// `(kind, value)` segment pairs. Match rules:
    /// - Segment count must be equal.
    /// - A `Wildcard` pattern segment matches any topic segment.
    /// - A `Literal` pattern segment matches only when the value is equal.
    pub fn matches_topic_segments(&self, segments: &[(String, String)]) -> bool {
        if self.segments.len() != segments.len() {
            return false;
        }
        self.segments
            .iter()
            .zip(segments.iter())
            .all(|(pat, (_kind, value))| match pat {
                TopicPatternSegment::Wildcard => true,
                TopicPatternSegment::Literal(lit) => lit == value,
            })
    }
}

// =============================================================================
// Collections - what one connection holds of a panel's collection
// =============================================================================

/// Item ids are kept as keyed hashes: a connection may hold 10 000 items per
/// collection, and only their count matters to Core. The keys are random
/// per process, so an addon cannot pick ids that collide on purpose.
fn item_hasher() -> &'static RandomState {
    static HASHER: OnceLock<RandomState> = OnceLock::new();
    HASHER.get_or_init(RandomState::new)
}

/// One declared collection of an open panel as one connection sees it.
#[derive(Debug, Clone)]
pub struct CollectionTrack {
    max_items: u32,
    /// The browser computes a derived collection from its source; a delta
    /// for it is refused, whatever the cursor.
    derived: bool,
    /// Continuity state after the last delta delivered on this connection
    /// (`seq`, reset in progress); `None` until the first one after the
    /// panel opened, which continues the cursor the browser reported in
    /// `PanelOpen` (the browser checks that one).
    cursor: Option<DeltaCursor>,
    /// The `PanelOpen` reported no cursor: the browser holds nothing of the
    /// collection and takes only a reset until it has one. A delta of
    /// another sender (a background push) reaching the panel between its
    /// shell and the open's own reset waits in `waiting`.
    holds_nothing: bool,
    /// Scopes the browser report or queued windows before the first delivery.
    initial_origin: Option<u64>,
    /// The call whose chunked reset the connection is taking. Only its chunks
    /// continue the reset; a window of any other sender carries what changed,
    /// not what the missing chunks hold, also when its base fits.
    reset_by: Option<CallId>,
    /// Calls that sent the first chunk of a reset and not yet its last one.
    mid_reset: Vec<CallId>,
    /// Windows of other senders that arrived before the reset the connection
    /// waits for was complete. The browser would take one for a gap and
    /// reopen the panel, superseding the open still rendering - over and over
    /// while the background keeps working - so they follow the reset instead.
    waiting: VecDeque<WaitingWindow>,
    /// Highest `seq` of a waiting window that was dropped. A reset ending
    /// below it leaves the connection without those changes.
    dropped_to: u64,
    /// Items the connection holds, known from the first reset on; `None`
    /// while the base the browser kept from earlier is unknown to Core.
    /// Shared so a batch checkpoint costs no copy of the set.
    items: Option<Arc<HashSet<u64>>>,
    /// A delta was refused for exceeding `max_items`: the browser lacks it,
    /// so nothing more is delivered until the panel reopens.
    poisoned: bool,
}

/// A delta held back until the reset of its collection is complete. Shared so
/// a batch checkpoint copies no items.
#[derive(Debug, Clone)]
struct WaitingWindow {
    item: Arc<OutboxItem>,
    seq: u64,
    bytes: usize,
    source: DeltaSource,
}

/// Bytes of windows one collection may hold back. Past it the lowest versions
/// are dropped first: those are the ones the reset most likely covers.
const WAITING_WINDOWS_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Who sent a collection delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaSource {
    call: CallId,
    /// Set for a delta that waited behind a reset: whether it is a chunk of a
    /// reset itself, which was known when it arrived.
    waited: Option<bool>,
}

impl DeltaSource {
    /// A delta as `call` sends it.
    pub fn live(call: CallId) -> Self {
        Self { call, waited: None }
    }
}

/// Why a collection delta is not delivered to one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionRefusal {
    NotDeclared,
    /// The collection is derived (`CollectionDecl.derive`): only the browser
    /// fills it.
    Derived,
    /// The delta does not continue what this connection holds; delivering
    /// it would leave the browser with a gap.
    Gap,
    TooManyItems,
    /// An earlier delta of this collection was refused on this connection.
    Poisoned,
}

/// What a connection does with one collection delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionStep {
    Deliver,
    /// The connection already holds everything the delta carries.
    AlreadyHeld,
    /// It follows the reset the connection waits for or is taking from
    /// another call ([`SessionState::hold_collection_delta`]).
    Hold(DeltaSource),
}

impl CollectionTrack {
    fn new(decl: &CollectionDecl, reported: Option<&(u64, Option<u64>)>) -> Self {
        Self {
            max_items: decl.max_items,
            derived: decl.is_derived(),
            cursor: None,
            holds_nothing: reported.is_none(),
            initial_origin: reported.and_then(|(_, origin)| *origin),
            reset_by: None,
            mid_reset: Vec::new(),
            waiting: VecDeque::new(),
            dropped_to: 0,
            items: None,
            poisoned: false,
        }
    }

    /// Whether the delta is a chunk of a reset, following each call's resets
    /// as they arrive.
    fn is_reset_chunk(&mut self, delta: &CollectionDelta, source: DeltaSource) -> bool {
        if let Some(known) = source.waited {
            return known;
        }
        let open = self.mid_reset.contains(&source.call);
        if delta.final_chunk {
            self.mid_reset.retain(|c| *c != source.call);
        } else if delta.reset && !open {
            self.mid_reset.push(source.call);
        }
        delta.reset || open
    }

    fn apply(
        &mut self,
        delta: &CollectionDelta,
        source: DeltaSource,
    ) -> Result<CollectionStep, CollectionRefusal> {
        if self.derived {
            return Err(CollectionRefusal::Derived);
        }
        if self.poisoned {
            return Err(CollectionRefusal::Poisoned);
        }
        let origin = self.cursor.map_or(self.initial_origin, |c| c.origin);
        if origin != delta.origin {
            // Even while a reset is in progress, an unrelated clock cannot tell
            // us that a window is already held or safe to replay afterwards.
            if !delta.reset && (self.cursor.is_some() || !self.holds_nothing) {
                return Err(CollectionRefusal::Gap);
            }
            self.initial_origin = delta.origin;
            self.waiting.clear();
            self.dropped_to = 0;
            self.mid_reset.clear();
            self.reset_by = None;
            self.cursor = None;
        }
        let reset_chunk = self.is_reset_chunk(delta, source);
        let hold = CollectionStep::Hold(DeltaSource {
            waited: Some(reset_chunk),
            ..source
        });
        if self.cursor.is_none() && self.holds_nothing && !delta.reset {
            return Ok(hold);
        }
        // Without a cursor the delta continues the one the browser reported
        // in `PanelOpen`, which the browser checks itself.
        if let Some(cursor) = self.cursor {
            let foreign = cursor.resetting && self.reset_by != Some(source.call);
            // The rest of a reset whose beginning did not apply here: what it
            // lacks is missing, however well its base fits.
            let orphan = reset_chunk && !delta.reset && !cursor.resetting;
            let continuity = if !foreign && !orphan {
                delta.continuity(cursor)
            } else if delta.seq <= cursor.seq {
                DeltaContinuity::AlreadyHeld
            } else if foreign && !self.reset_abandoned() {
                return Ok(hold);
            } else {
                DeltaContinuity::Gap
            };
            match continuity {
                DeltaContinuity::Apply => {}
                DeltaContinuity::AlreadyHeld => return Ok(CollectionStep::AlreadyHeld),
                DeltaContinuity::Gap => return Err(CollectionRefusal::Gap),
            }
        }
        let hasher = item_hasher();
        if delta.reset {
            self.items = Some(Arc::new(HashSet::with_capacity(delta.upserts.len())));
        }
        match &mut self.items {
            Some(shared) => {
                // Copies the set only while a batch checkpoint shares it.
                let held = Arc::make_mut(shared);
                for id in &delta.removes {
                    held.remove(&hasher.hash_one(id.as_str()));
                }
                for item in &delta.upserts {
                    if let Ok(id) = tentaflow_sdk_spec::protocol::ui::collection::item_id(item) {
                        held.insert(hasher.hash_one(id));
                    }
                }
                if held.len() > self.max_items as usize {
                    self.poisoned = true;
                    return Err(CollectionRefusal::TooManyItems);
                }
            }
            // The browser's base is unknown, so only the delta itself can be
            // measured against the limit.
            None if delta.upserts.len() > self.max_items as usize => {
                self.poisoned = true;
                return Err(CollectionRefusal::TooManyItems);
            }
            None => {}
        }
        let cursor = delta.cursor_after(self.cursor);
        self.reset_by = cursor.resetting.then_some(source.call);
        self.cursor = Some(cursor);
        Ok(CollectionStep::Deliver)
    }

    fn hold(&mut self, window: WaitingWindow) {
        self.waiting.push_back(window);
        let mut bytes: usize = self.waiting.iter().map(|w| w.bytes).sum();
        while bytes > WAITING_WINDOWS_MAX_BYTES {
            let lowest = (0..self.waiting.len()).min_by_key(|i| self.waiting[*i].seq);
            let Some(dropped) = lowest.and_then(|i| self.waiting.remove(i)) else {
                break;
            };
            bytes -= dropped.bytes;
            self.dropped_to = self.dropped_to.max(dropped.seq);
        }
    }

    /// The waiting window the connection takes next, in arrival order: any
    /// once no reset is awaited or in progress, else a chunk of that reset.
    fn next_waiting(&mut self) -> Option<WaitingWindow> {
        if !self.cursor?.resetting {
            return self.waiting.pop_front();
        }
        let next = self.waiting.iter().position(|w| self.continues_reset(w))?;
        self.waiting.remove(next)
    }

    fn continues_reset(&self, window: &WaitingWindow) -> bool {
        window.source.waited == Some(true) && self.reset_by == Some(window.source.call)
    }

    /// The reset in progress will never get its last chunk.
    fn reset_abandoned(&self) -> bool {
        self.reset_by
            .is_some_and(|call| !self.mid_reset.contains(&call))
            && !self.waiting.iter().any(|w| self.continues_reset(w))
    }

    /// What the connection holds stays incomplete unless the panel reopens:
    /// nothing still on its way brings the missing part.
    fn is_torn(&self) -> bool {
        if self.poisoned {
            return false;
        }
        self.reset_abandoned()
            || self.waiting.is_empty()
                && self
                    .cursor
                    .is_some_and(|c| !c.resetting && c.seq < self.dropped_to)
    }

    /// `call` sends nothing more. A reset it left without its last chunk is
    /// no reset: its waiting chunks go. Returns whether it left one.
    fn end_call(&mut self, call: CallId) -> bool {
        if !self.mid_reset.contains(&call) {
            return false;
        }
        self.mid_reset.retain(|c| *c != call);
        let dropped_to = &mut self.dropped_to;
        self.waiting.retain(|w| {
            let cut = w.source.call == call && w.source.waited == Some(true);
            if cut {
                *dropped_to = w.seq.max(*dropped_to);
            }
            !cut
        });
        true
    }
}

// =============================================================================
// UiCredits - credit-based flow control
// =============================================================================

#[derive(Debug, Clone)]
pub struct UiCredits {
    available: u32,
    initial: u32,
    consumed_in_window: u32,
}

impl UiCredits {
    fn new(initial: u32) -> Self {
        Self {
            available: initial,
            initial,
            consumed_in_window: 0,
        }
    }

    fn try_consume(&mut self) -> Result<(), SessionError> {
        if self.available == 0 {
            return Err(SessionError::CreditsExhausted);
        }
        self.available -= 1;
        self.consumed_in_window += 1;
        Ok(())
    }

    fn grant(&mut self, amount: u32) {
        self.available = self.available.saturating_add(amount);
        self.consumed_in_window = 0;
    }

    fn should_grant(&self) -> bool {
        self.consumed_in_window >= self.initial / 2
    }
}

// =============================================================================
// UI call stamp - which screen an addon call is painting
// =============================================================================

/// What made the host call the addon on behalf of a UI connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiCallKind {
    /// A browser `Action`: its messages answer that action.
    Action,
    ServerCall,
    AuthReplay,
    /// A browser `PanelOpen`: its messages build that panel.
    PanelOpen,
    /// Work the host continues on a connection's behalf after the call that
    /// started it returned (a bound LLM stream): its messages answer no
    /// request, carry the starting call's intent as basis and its epoch.
    Background,
    /// The action a bound stream named to run when it ended on its own: an
    /// action of that panel and connection that answers no browser request
    /// (no `correlation_id`, no ack), stamped with `intent` as basis.
    StreamCompletion,
}

/// Bound by Core after reading the server function descriptor. The browser
/// can stop only a non-mutating call in its own panel epoch.
#[derive(Debug)]
pub(crate) struct ReadIntent {
    pub epoch: u64,
    pub intent: u64,
    pub cancelled: tokio_util::sync::CancellationToken,
}

/// Shared between a lane job and the addon call it runs. `superseded` is set
/// when a newer call of the same action replaced this one on a `latest` /
/// `stream` lane, or when its connection went away; host functions then refuse
/// the call's UI messages and ephemeral writes so the addon stops early.
#[derive(Debug)]
pub struct LaneTicket {
    call: CallId,
    superseded: AtomicBool,
    pub(crate) read: OnceLock<ReadIntent>,
    /// The addon code generation the call was admitted under, plus one
    /// (0 = not pinned): the call runs on that code or not at all.
    code_pin: AtomicU64,
    /// The panel cursor, SQL read and emitted deltas must name one store.
    pub(crate) store_origin: OnceLock<u64>,
}

impl LaneTicket {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            call: CallId::next(),
            superseded: AtomicBool::new(false),
            read: OnceLock::new(),
            code_pin: AtomicU64::new(0),
            store_origin: OnceLock::new(),
        })
    }

    /// Identity of the call the ticket was issued for.
    pub fn call(&self) -> CallId {
        self.call
    }

    pub fn supersede(&self) {
        self.superseded.store(true, Ordering::Release);
        if let Some(read) = self.read.get() {
            read.cancelled.cancel();
        }
    }

    pub fn is_superseded(&self) -> bool {
        self.superseded.load(Ordering::Acquire)
            || self
                .read
                .get()
                .is_some_and(|read| read.cancelled.is_cancelled())
    }

    /// Pins the call to the addon code generation it was admitted under.
    pub fn pin(&self, generation: u64) {
        self.code_pin.store(generation + 1, Ordering::Release);
    }

    /// The pinned code generation, if any.
    pub fn pinned(&self) -> Option<u64> {
        self.code_pin.load(Ordering::Acquire).checked_sub(1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupersedeKey {
    Action(String),
    ServerFn(String),
}

/// Provenance of a UI-driven addon call. Set by the host only - the addon can
/// neither see nor forge it - and carried in `AddonCallProvenance::ui`.
#[derive(Debug, Clone)]
pub struct UiCallStamp {
    pub connection_id: u64,
    /// Organization of the session the call came from: the call runs only
    /// on an executor of it.
    pub org_id: String,
    pub panel_id: String,
    pub panel_epoch: u64,
    /// Transport correlation id of the request that caused the call (the
    /// browser's intent number).
    pub intent: u64,
    pub kind: UiCallKind,
    pub lane: ActionLane,
    /// Function and action names occupy separate namespaces on the shared lane.
    pub supersede_key: Option<SupersedeKey>,
    pub ticket: Arc<LaneTicket>,
}

impl PartialEq for UiCallStamp {
    fn eq(&self, other: &Self) -> bool {
        self.connection_id == other.connection_id
            && self.org_id == other.org_id
            && self.panel_id == other.panel_id
            && self.supersede_key == other.supersede_key
            && self.panel_epoch == other.panel_epoch
            && self.intent == other.intent
            && self.kind == other.kind
            && self.lane == other.lane
            && Arc::ptr_eq(&self.ticket, &other.ticket)
    }
}

impl Eq for UiCallStamp {}

// =============================================================================
// UiOutbox - ordered per-connection queue of UI envelopes
// =============================================================================

/// One message waiting for the socket.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxItem {
    pub payload: UiPayload,
    /// Transport correlation id of the browser request this message answers.
    pub correlation_id: Option<u64>,
    /// Freshness stamp (`Envelope.basis_seq`).
    pub basis_seq: Option<u64>,
}

impl OutboxItem {
    /// An answer the host owes the page (an action's ack, a failed open, a
    /// panel reset, a server reply). The page waits for it, so an overflow
    /// reset keeps it instead of dropping it with the backlog.
    fn is_host_answer(&self) -> bool {
        matches!(
            self.payload,
            UiPayload::ActionAck(_)
                | UiPayload::PanelError(_)
                | UiPayload::PanelReset(_)
                | UiPayload::ServerReply(_)
        )
    }

    /// A lifecycle error without correlation: the panel's session ends.
    fn is_terminal_error(&self) -> bool {
        self.correlation_id.is_none() && matches!(self.payload, UiPayload::PanelError(_))
    }

    /// The envelope the item leaves as.
    fn envelope(self, session_id: SessionId, msg_id: u64, ts_ms: i64) -> Envelope<UiPayload> {
        Envelope {
            protocol_version: ProtocolVersion::V1,
            channel: Channel::Ui,
            msg_id,
            correlation_id: self.correlation_id,
            ts_ms,
            session_id,
            trace_id: None,
            deadline_ms: None,
            priority: Priority::Interactive,
            flags: Flags::RELIABLE,
            payload: self.payload,
            basis_seq: self.basis_seq,
        }
    }

    /// Length of the item's encoded envelope. `msg_id` is assigned only when
    /// the envelope leaves, so the widest one is assumed; the time stamp of
    /// a later send has the same CBOR width.
    fn encoded_size(&self, session_id: SessionId) -> usize {
        let envelope =
            self.clone()
                .envelope(session_id, u64::MAX, chrono::Utc::now().timestamp_millis());
        minicbor::to_vec(&envelope).map_or(0, |b| b.len())
    }

    /// Drops the result of a server reply: what stays is the status naming
    /// why it was lost (`QueueOverflowed`: the mutation may have run).
    fn cut_result(&mut self, code: tentaflow_sdk_spec::ErrorCode, message: &str) {
        if let UiPayload::ServerReply(reply) = &mut self.payload {
            if reply.result.take().is_some() {
                reply.status = tentaflow_sdk_spec::protocol::ui::action::ActionStatus::Error {
                    error_code: code.as_u16(),
                    message: message.to_owned(),
                };
            }
        }
    }

    /// Bytes of the server reply result the item carries, if any.
    fn result_len(&self) -> Option<usize> {
        match &self.payload {
            UiPayload::ServerReply(r) => r.result.as_ref().map(Vec::len),
            _ => None,
        }
    }

    fn reset_epoch(&self) -> Option<u64> {
        match &self.payload {
            UiPayload::PanelReset(r) => Some(r.new_panel_epoch),
            _ => None,
        }
    }

    fn panel(&self) -> Option<(&str, &str)> {
        match &self.payload {
            UiPayload::PanelReset(r) => Some((&r.addon_id, &r.panel_id)),
            UiPayload::PanelError(e) => Some((&e.addon_id, &e.panel_id)),
            _ => None,
        }
    }
}

/// Result of offering a message to an outbox.
#[derive(Debug, Clone, PartialEq)]
pub enum OutboxPush {
    Queued,
    /// The queue was full; the message comes back untouched.
    Full(Box<OutboxItem>),
    Closed,
}

struct Queued {
    item: OutboxItem,
    size: usize,
    host: bool,
}

struct OutboxInner {
    queue: VecDeque<Queued>,
    /// Encoded bytes of everything queued.
    bytes: usize,
    /// Queued regular messages: only they count against the message
    /// capacity, so acks the page waits for never crowd content out.
    regular: usize,
    /// `msg_id` of the next envelope handed to the socket. Assigned when the
    /// envelope leaves, not when it is queued, so frames dropped by an
    /// overflow never leave a gap the browser would read as loss.
    next_msg_id: u64,
    closed: bool,
    /// The WebSocket close the connection must end with.
    close_code: Option<(u16, &'static str)>,
}

impl OutboxInner {
    /// Queues an item, merging the final items of a panel: a reset replaces
    /// a waiting reset of the same panel with a lower epoch (and is dropped
    /// when the waiting one is newer), a terminal error removes it, and a
    /// reset after a terminal error of its panel is dropped. A correlated
    /// error is an ordinary answer and merges with nothing.
    fn insert(&mut self, item: OutboxItem, size: usize) {
        if let Some((addon_id, panel_id)) = item.panel() {
            let (addon_id, panel_id) = (addon_id.to_owned(), panel_id.to_owned());
            let same = |q: &Queued| q.item.panel() == Some((addon_id.as_str(), panel_id.as_str()));
            if let Some(epoch) = item.reset_epoch() {
                let superseded = self.queue.iter().any(|q| {
                    same(q)
                        && (q.item.is_terminal_error()
                            || q.item.reset_epoch().is_some_and(|e| e >= epoch))
                });
                if superseded {
                    return;
                }
            }
            if item.reset_epoch().is_some() || item.is_terminal_error() {
                let mut dropped = 0;
                self.queue.retain(|q| {
                    let reset = same(q) && q.item.reset_epoch().is_some();
                    if reset {
                        dropped += q.size;
                    }
                    !reset
                });
                self.bytes -= dropped;
            }
        }
        let host = item.is_host_answer();
        self.bytes += size;
        self.regular += usize::from(!host);
        self.queue.push_back(Queued { item, size, host });
    }

    /// Panel answers kept beside the content (final items and correlated
    /// errors). Past [`UI_RETAINED_MAX`] the connection closes.
    fn retained_overflow(&mut self) -> bool {
        let retained = self
            .queue
            .iter()
            .filter(|q| q.item.panel().is_some())
            .count();
        if retained <= UI_RETAINED_MAX {
            return false;
        }
        self.close_with(UI_RETAINED_CLOSE);
        RETAINED_OVERFLOWS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            retained,
            "ui outbox: too many panel answers retained, connection closed"
        );
        true
    }

    fn close_with(&mut self, code: (u16, &'static str)) {
        self.closed = true;
        self.queue.clear();
        self.bytes = 0;
        self.regular = 0;
        self.close_code = Some(code);
    }

    fn reserve_exhausted(&mut self) {
        self.close_with(UI_OUTBOX_CLOSE);
        RESERVE_EXHAUSTED.fetch_add(1, Ordering::Relaxed);
        tracing::warn!("ui outbox: host answer reserve exhausted, connection closed");
    }
}

/// Ordered queue of UI messages for one connection. Producers (addon calls,
/// lane workers) push typed payloads; the connection's drain task turns them
/// into `Envelope<UiPayload>` bytes with a continuous `msg_id`.
pub struct UiOutbox {
    inner: Mutex<OutboxInner>,
    notify: tokio::sync::Notify,
    session_id: SessionId,
    capacity: usize,
}

impl UiOutbox {
    pub fn new() -> Arc<Self> {
        Self::with_capacity(UI_OUTBOX_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(OutboxInner {
                queue: VecDeque::new(),
                bytes: 0,
                regular: 0,
                next_msg_id: 1,
                closed: false,
                close_code: None,
            }),
            notify: tokio::sync::Notify::new(),
            session_id: SessionId::from_bytes(*uuid::Uuid::new_v4().as_bytes()),
            capacity,
        })
    }

    /// Queues a message within the byte budget: regular content up to the
    /// budget less the host reserve (and the message capacity, which counts
    /// regular messages only), host answers up to the whole budget. A host
    /// answer past the whole budget closes the connection
    /// ([`UI_OUTBOX_CLOSE`]), and so does one more retained panel answer than
    /// [`UI_RETAINED_MAX`] ([`UI_RETAINED_CLOSE`]); the browser reconnects
    /// and resyncs every panel, which replaces what was waiting.
    fn push(&self, mut item: OutboxItem) -> OutboxPush {
        let pushed = {
            let mut inner = self.inner.lock();
            if inner.closed {
                return OutboxPush::Closed;
            }
            let regular_room = UI_OUTBOX_MAX_BYTES - UI_HOST_RESERVE_BYTES;
            if item.result_len().is_some_and(|n| {
                n > tentaflow_sdk_spec::protocol::ui::action::SERVER_REPLY_MAX_RESULT_BYTES
            }) {
                item.cut_result(
                    tentaflow_sdk_spec::ErrorCode::MessageTooLarge,
                    "result exceeds 64 KiB",
                );
            }
            let size = item.encoded_size(self.session_id);
            if item.is_host_answer() {
                // A result is regular content: one that does not fit where
                // content still fits is an overflow like any other (K13): the
                // caller resets the panels and the answer goes without it.
                if item.result_len().is_some() && inner.bytes + size > regular_room {
                    return OutboxPush::Full(Box::new(item));
                }
                if inner.bytes + size > UI_OUTBOX_MAX_BYTES {
                    inner.reserve_exhausted();
                    OutboxPush::Closed
                } else {
                    inner.insert(item, size);
                    if inner.retained_overflow() {
                        OutboxPush::Closed
                    } else {
                        OutboxPush::Queued
                    }
                }
            } else if inner.regular >= self.capacity || inner.bytes + size > regular_room {
                return OutboxPush::Full(Box::new(item));
            } else {
                inner.insert(item, size);
                OutboxPush::Queued
            }
        };
        self.notify.notify_one();
        pushed
    }

    /// Drops the backlog after an overflow, ignoring the capacity for what it
    /// queues instead: host answers already waiting (a server reply without
    /// its result) and `offered` (when it is one) stay in order, since the
    /// page waits for each of them, followed by `resets`, the reserved slot
    /// that tells the browser to rebuild what it lost. More than
    /// [`UI_RETAINED_MAX`] panel answers kept, or more bytes than the whole
    /// budget, close the connection instead.
    fn reset_pending(&self, offered: OutboxItem, resets: Vec<OutboxItem>) {
        {
            let mut inner = self.inner.lock();
            if inner.closed {
                return;
            }
            let kept: Vec<OutboxItem> = inner
                .queue
                .drain(..)
                .map(|q| q.item)
                .filter(OutboxItem::is_host_answer)
                .chain(offered.is_host_answer().then_some(offered))
                .chain(resets)
                .collect();
            inner.bytes = 0;
            inner.regular = 0;
            for mut item in kept {
                item.cut_result(
                    tentaflow_sdk_spec::ErrorCode::QueueOverflowed,
                    "result dropped by a queue overflow",
                );
                let size = item.encoded_size(self.session_id);
                inner.insert(item, size);
            }
            if !inner.retained_overflow() && inner.bytes > UI_OUTBOX_MAX_BYTES {
                inner.reserve_exhausted();
            }
        }
        self.notify.notify_one();
    }

    pub fn len(&self) -> usize {
        self.inner.lock().queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Encoded bytes waiting.
    pub fn bytes(&self) -> usize {
        self.inner.lock().bytes
    }

    /// Stops the outbox: pending messages are dropped and the drain task ends.
    pub fn close(&self) {
        {
            let mut inner = self.inner.lock();
            inner.closed = true;
            inner.queue.clear();
            inner.bytes = 0;
            inner.regular = 0;
        }
        self.notify.notify_one();
    }

    /// The WebSocket close the connection must end with, once the outbox
    /// closed for one.
    pub fn close_code(&self) -> Option<(u16, &'static str)> {
        self.inner.lock().close_code
    }

    /// Takes the next message and encodes it as an envelope with the next
    /// `msg_id`. `None` when nothing is waiting.
    pub fn pop_encoded(&self) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock();
        while let Some(Queued { item, size, host }) = inner.queue.pop_front() {
            inner.bytes -= size;
            inner.regular -= usize::from(!host);
            let envelope = item.envelope(
                self.session_id,
                inner.next_msg_id,
                chrono::Utc::now().timestamp_millis(),
            );
            match minicbor::to_vec(&envelope) {
                Ok(bytes) => {
                    inner.next_msg_id += 1;
                    return Some(bytes);
                }
                // The number is taken only by an envelope that leaves, so a
                // message that cannot be encoded costs no gap.
                Err(e) => tracing::warn!(error = %e, "ui outbox: envelope encode failed"),
            }
        }
        None
    }

    /// Waits for the next encoded envelope. `None` once the outbox is closed.
    pub async fn next_encoded(&self) -> Option<Vec<u8>> {
        loop {
            if let Some(bytes) = self.pop_encoded() {
                return Some(bytes);
            }
            if self.inner.lock().closed {
                return None;
            }
            // Single consumer: `notify_one` stores a permit when nobody waits,
            // so a push between the check above and this await is not lost.
            self.notify.notified().await;
        }
    }
}

// =============================================================================
// PanelOwnership
// =============================================================================

#[derive(Debug, Clone)]
pub struct PanelOwnership {
    pub(crate) client: super::bundled::PanelClient,
    pub(crate) reads: tokio_util::sync::CancellationToken,
    pub panel_epoch: u64,
    pub state_revision: u64,
    pub declared_slots: HashSet<String>,
    /// Declared backend actions and the lane each one runs on.
    pub declared_actions: HashMap<String, ActionLane>,
    pub declared_event_publish: Vec<TopicPattern>,
    pub declared_event_subscribe: Vec<TopicPattern>,
    /// Ids of `PanelShell.templates`; a slot fragment may name only these.
    pub declared_templates: HashSet<String>,
    /// `PanelShell.collections`, with what this connection holds of each.
    collections: HashMap<String, CollectionTrack>,
    /// Locale of the `PanelOpen` that opened the panel, for the addon's i18n
    /// table in the shell.
    pub locale: Option<String>,
    /// A reopened panel may already be current and receive no first delta.
    reported_collections: HashMap<String, (u64, Option<u64>)>,
    pub(crate) observes_collab_store: bool,
    pub(crate) observes_collab_notices: bool,
    pub(crate) store_watch: Option<Arc<tokio_util::sync::DropGuard>>,
    /// Set to `true` after `register_shell` succeeds. Prevents double
    /// registration for the same panel open cycle.
    shell_registered: bool,
    /// Slots the shell gave to the client (`SlotDecl.owner = Client`): the
    /// addon may show and hide them, never write their content.
    client_slots: HashSet<String>,
    /// Correlation id of the `PanelOpen` that opened this epoch: the browser
    /// abandons an open it never learned the epoch of by this intent.
    open_intent: Option<u64>,
}

impl PanelOwnership {
    fn new(panel_epoch: u64) -> Self {
        Self {
            panel_epoch,
            reads: tokio_util::sync::CancellationToken::new(),
            state_revision: 0,
            declared_slots: HashSet::new(),
            declared_actions: HashMap::new(),
            declared_event_publish: Vec::new(),
            declared_event_subscribe: Vec::new(),
            declared_templates: HashSet::new(),
            collections: HashMap::new(),
            locale: None,
            reported_collections: HashMap::new(),
            observes_collab_store: false,
            observes_collab_notices: false,
            store_watch: None,
            client: None,
            shell_registered: false,
            client_slots: HashSet::new(),
            open_intent: None,
        }
    }

    pub fn declares_collection(&self, collection_id: &str) -> bool {
        self.collections.contains_key(collection_id)
    }

    pub(crate) fn server_collections(&self) -> impl Iterator<Item = &str> {
        self.collections
            .iter()
            .filter(|(_, track)| !track.derived)
            .map(|(id, _)| id.as_str())
    }

    /// The boolean distinguishes a send in this panel from a browser
    /// cursor. Only the former can have initialized companion state in
    /// this epoch. A browser cannot invent a collection through PanelOpen.
    pub(crate) fn resume_cursor(&self, id: &str, origin: Option<u64>) -> Option<(u64, bool)> {
        let track = self.collections.get(id)?;
        if track.derived || track.poisoned {
            return None;
        }
        match track.cursor {
            Some(cursor) if cursor.resetting || cursor.origin != origin => None,
            Some(cursor) => Some((cursor.seq, true)),
            None => self
                .reported_collections
                .get(id)
                .filter(|(_, reported)| *reported == origin)
                .map(|(seq, _)| (*seq, false)),
        }
    }
}

/// A panel that left a session, with the ephemeral state keys its calls wrote
/// (see `SessionRegistry::release_closed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedPanel {
    pub addon_id: String,
    pub panel_id: String,
    pub panel_epoch: u64,
    pub ephemeral_keys: HashSet<(String, String)>,
}

// =============================================================================
// SessionError
// =============================================================================

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    #[error("panel not open: addon={addon_id} panel={panel_id}")]
    PanelNotOpen { addon_id: String, panel_id: String },

    #[error("epoch mismatch: expected {expected}, got {got}")]
    EpochMismatch { expected: u64, got: u64 },

    #[error("slot ownership violation: addon={addon_id} panel={panel_id} slot={slot_id}")]
    SlotOwnershipViolation {
        addon_id: String,
        panel_id: String,
        slot_id: String,
    },

    #[error("reserved slot prefix in slot_id: {slot_id}")]
    ReservedSlotPrefix { slot_id: String },

    #[error("action not declared: addon={addon_id} panel={panel_id} action={action_id}")]
    ActionNotDeclared {
        addon_id: String,
        panel_id: String,
        action_id: String,
    },

    #[error("reserved namespace: {path_root}")]
    ReservedNamespace { path_root: String },

    #[error("event topic not declared: addon={addon_id}")]
    EventTopicNotDeclared { addon_id: String },

    #[error("UI credits exhausted")]
    CreditsExhausted,

    #[error("shell already registered: addon={addon_id} panel={panel_id}")]
    ShellAlreadyRegistered { addon_id: String, panel_id: String },

    #[error("no UI session for connection {connection_id}")]
    NoSession { connection_id: u64 },

    #[error("too many open panels on this connection (max {max})")]
    TooManyPanels { max: usize },

    #[error("slot belongs to the client: addon={addon_id} panel={panel_id} slot={slot_id}")]
    SlotOwnedByClient {
        addon_id: String,
        panel_id: String,
        slot_id: String,
    },
}

impl SessionError {
    /// Stable name of the error, for logs and audit rows that must not carry
    /// the ids and values the message names.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::PanelNotOpen { .. } => "panel_not_open",
            Self::EpochMismatch { .. } => "epoch_mismatch",
            Self::SlotOwnershipViolation { .. } => "slot_ownership_violation",
            Self::ReservedSlotPrefix { .. } => "reserved_slot_prefix",
            Self::ActionNotDeclared { .. } => "action_not_declared",
            Self::ReservedNamespace { .. } => "reserved_namespace",
            Self::EventTopicNotDeclared { .. } => "event_topic_not_declared",
            Self::CreditsExhausted => "credits_exhausted",
            Self::ShellAlreadyRegistered { .. } => "shell_already_registered",
            Self::NoSession { .. } => "no_session",
            Self::TooManyPanels { .. } => "too_many_panels",
            Self::SlotOwnedByClient { .. } => "slot_owned_by_client",
        }
    }
}

// =============================================================================
// SessionState
// =============================================================================

/// Entry in the open-panels list. Vec-based for zero-allocation lookups
/// (typical session has 1-3 open panels; linear scan beats HashMap).
#[derive(Debug)]
struct OpenPanel {
    addon_id: String,
    panel_id: String,
    ownership: PanelOwnership,
    ephemeral_keys: HashSet<(String, String)>,
}

impl OpenPanel {
    fn into_closed(self) -> ClosedPanel {
        // The browser may have left without a CancelRead frame. This
        // epoch alone owns the read jobs, even across shell checkpoints.
        self.ownership.reads.cancel();
        ClosedPanel {
            addon_id: self.addon_id,
            panel_id: self.panel_id,
            panel_epoch: self.ownership.panel_epoch,
            ephemeral_keys: self.ephemeral_keys,
        }
    }
}

/// Saved panel declarations of one session (`SessionState::checkpoint`),
/// with how many shells were waiting for their commit.
#[derive(Debug)]
pub struct PanelCheckpoint(Vec<(String, String, PanelOwnership)>, usize);

/// What happened to a message offered through `SessionState::enqueue`.
#[derive(Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Queued,
    /// The connection is closing; nothing was queued.
    Closed,
    /// The outbox was full: pending frames were dropped, every panel of the
    /// connection closed and one `PanelReset` per panel queued instead. The
    /// closed panels still need `SessionRegistry::release_closed`.
    Overflowed(Vec<ClosedPanel>),
}

pub struct SessionState {
    open_panels: Vec<OpenPanel>,
    ui_credits: UiCredits,
    /// Highest intent of this connection whose action / panel open finished.
    last_completed_intent: u64,
    /// `(completion seq, intent)` of the latest raises of
    /// `last_completed_intent`, oldest first.
    completions: VecDeque<(u64, u64)>,
    /// Newest entry that fell out of `completions`.
    evicted: Option<(u64, u64)>,
    outbox: Arc<UiOutbox>,
    /// The connection's collab opens registry (lock `O`, taken under this
    /// session's lock): its mirror follows every committed panel change.
    opens: Arc<BrowserOpens>,
    /// Shells registered by the operation in progress, committed to the
    /// mirror (`opening` to `ready`) only when the operation succeeds
    /// ([`Self::commit_shells`]); a restored checkpoint drops them.
    shell_commits: Vec<(String, String, u64)>,
    /// Collections (addon, panel, id) whose panel was reopened because a call
    /// ended without completing their reset, until a reset completes. An
    /// addon that fails the same way on every open would reopen it forever.
    reopened_for: HashSet<(String, String, String)>,
}

impl std::fmt::Debug for SessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionState")
            .field("open_panels", &self.open_panels)
            .field("last_completed_intent", &self.last_completed_intent)
            .finish_non_exhaustive()
    }
}

impl SessionState {
    /// A session with an outbox of its own (tests and tools that inspect it
    /// through `outbox()`).
    pub fn new() -> Self {
        Self::with_outbox(UiOutbox::new())
    }

    /// A session with a mirror of its own, bound to no collab connection.
    pub fn with_outbox(outbox: Arc<UiOutbox>) -> Self {
        Self::for_connection(outbox, BrowserOpens::new(0))
    }

    pub fn for_connection(outbox: Arc<UiOutbox>, opens: Arc<BrowserOpens>) -> Self {
        Self {
            open_panels: Vec::with_capacity(4),
            ui_credits: UiCredits::new(INITIAL_UI_CREDITS),
            last_completed_intent: 0,
            completions: VecDeque::new(),
            evicted: None,
            outbox,
            opens,
            shell_commits: Vec::new(),
            reopened_for: HashSet::new(),
        }
    }

    /// A panel left the session: what collab bound to it closes.
    fn panel_gone(&self, addon_id: &str, panel_id: &str) {
        crate::collab::global().close_panel_handles(&self.opens, addon_id, panel_id);
    }

    pub fn outbox(&self) -> &Arc<UiOutbox> {
        &self.outbox
    }

    #[inline]
    fn find_panel(&self, addon_id: &str, panel_id: &str) -> Option<usize> {
        self.open_panels
            .iter()
            .position(|p| p.addon_id == addon_id && p.panel_id == panel_id)
    }

    /// Opens a panel under `panel_epoch`. A panel already open under the same
    /// (addon, panel) on this connection is replaced - the page reopened it -
    /// and returned for cleanup.
    pub fn open_panel(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
    ) -> Option<ClosedPanel> {
        let replaced = self.close_panel(addon_id, panel_id);
        self.open_panels.push(OpenPanel {
            addon_id: addon_id.to_owned(),
            panel_id: panel_id.to_owned(),
            ownership: PanelOwnership::new(panel_epoch),
            ephemeral_keys: HashSet::new(),
        });
        self.opens
            .lock()
            .panel_opening(addon_id, panel_id, panel_epoch);
        replaced
    }

    /// Removes a panel, returning it for cleanup.
    pub fn close_panel(&mut self, addon_id: &str, panel_id: &str) -> Option<ClosedPanel> {
        let idx = self.find_panel(addon_id, panel_id)?;
        let closed = self.open_panels.swap_remove(idx).into_closed();
        self.panel_gone(addon_id, panel_id);
        Some(closed)
    }

    /// Removes the panel that the `PanelOpen` with correlation `open_intent`
    /// opened, whether its shell came or not; nothing when that panel is
    /// gone or was opened again since.
    pub fn close_panel_by_intent(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        open_intent: u64,
    ) -> Option<ClosedPanel> {
        let idx = self.find_panel(addon_id, panel_id)?;
        if self.open_panels[idx].ownership.open_intent != Some(open_intent) {
            return None;
        }
        self.close_panel(addon_id, panel_id)
    }

    /// Removes a panel only when it is still open under `panel_epoch`: a close
    /// for an epoch this session no longer has (already reopened, or from a
    /// previous connection) changes nothing.
    pub fn close_panel_epoch(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
    ) -> Option<ClosedPanel> {
        let idx = self.find_panel(addon_id, panel_id)?;
        if self.open_panels[idx].ownership.panel_epoch != panel_epoch {
            return None;
        }
        self.close_panel(addon_id, panel_id)
    }

    fn close_all_panels(&mut self) -> Vec<ClosedPanel> {
        let closed: Vec<ClosedPanel> = self
            .open_panels
            .drain(..)
            .map(OpenPanel::into_closed)
            .collect();
        for panel in &closed {
            self.panel_gone(&panel.addon_id, &panel.panel_id);
        }
        closed
    }

    /// Closes every open panel of an addon (its runtime is swapped or
    /// unloaded), returning them.
    pub fn close_addon_panels(&mut self, addon_id: &str) -> Vec<ClosedPanel> {
        let ids: Vec<String> = self
            .open_panels
            .iter()
            .filter(|p| p.addon_id == addon_id)
            .map(|p| p.panel_id.clone())
            .collect();
        ids.iter()
            .filter_map(|panel_id| self.close_panel(addon_id, panel_id))
            .collect()
    }

    pub fn get_panel(&self, addon_id: &str, panel_id: &str) -> Option<&PanelOwnership> {
        let idx = self.find_panel(addon_id, panel_id)?;
        Some(&self.open_panels[idx].ownership)
    }

    pub fn get_panel_mut(&mut self, addon_id: &str, panel_id: &str) -> Option<&mut PanelOwnership> {
        let idx = self.find_panel(addon_id, panel_id)?;
        Some(&mut self.open_panels[idx].ownership)
    }

    /// Ownership of a panel that is open under exactly `panel_epoch`.
    pub fn panel_at_epoch(
        &self,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
    ) -> Result<&PanelOwnership, SessionError> {
        let ownership =
            self.get_panel(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        if ownership.panel_epoch != panel_epoch {
            return Err(SessionError::EpochMismatch {
                expected: ownership.panel_epoch,
                got: panel_epoch,
            });
        }
        Ok(ownership)
    }

    /// Whether a valid PanelShell was registered for this open panel. Used
    /// after a panel open to detect an addon that produced no shell (which
    /// would render as a blank panel), so the host can fail the open instead.
    pub fn is_shell_registered(&self, addon_id: &str, panel_id: &str) -> bool {
        self.get_panel(addon_id, panel_id)
            .is_some_and(|o| o.shell_registered)
    }

    /// Whether this connection has ANY panel of the addon open. The generic
    /// panel file upload does not carry a panel_id, so it is authorized by the
    /// same ownership model as `Action` (a panel must be open on this socket)
    /// without binding the upload to one panel.
    pub fn has_open_panel_for_addon(&self, addon_id: &str) -> bool {
        self.open_panels.iter().any(|p| p.addon_id == addon_id)
    }

    /// The addons this connection has at least one panel of open.
    /// Every open panel as (addon, panel, epoch).
    pub fn open_panel_epochs(&self) -> Vec<(String, String, u64)> {
        self.open_panels
            .iter()
            .map(|p| {
                (
                    p.addon_id.clone(),
                    p.panel_id.clone(),
                    p.ownership.panel_epoch,
                )
            })
            .collect()
    }

    /// Called when the host receives a PanelShell declaration from the addon.
    /// Validates epoch, rejects reserved slot prefixes, and stores all
    /// declarations on the panel ownership record.
    #[allow(clippy::too_many_arguments)]
    pub fn register_shell(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
        slots: HashSet<String>,
        actions: HashMap<String, ActionLane>,
        publish_topics: Vec<TopicPattern>,
        subscribe_topics: Vec<TopicPattern>,
    ) -> Result<(), SessionError> {
        let idx =
            self.find_panel(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        let ownership = &mut self.open_panels[idx].ownership;

        if ownership.shell_registered {
            return Err(SessionError::ShellAlreadyRegistered {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
            });
        }

        if ownership.panel_epoch != panel_epoch {
            return Err(SessionError::EpochMismatch {
                expected: ownership.panel_epoch,
                got: panel_epoch,
            });
        }

        for slot_id in &slots {
            if slot_id.starts_with(RESERVED_SLOT_PREFIX) {
                return Err(SessionError::ReservedSlotPrefix {
                    slot_id: slot_id.clone(),
                });
            }
        }

        ownership.declared_slots = slots;
        ownership.declared_actions = actions;
        ownership.declared_event_publish = publish_topics;
        ownership.declared_event_subscribe = subscribe_topics;
        ownership.shell_registered = true;
        self.shell_commits
            .push((addon_id.to_owned(), panel_id.to_owned(), panel_epoch));

        Ok(())
    }

    /// Whether every shell the current operation registered still has its
    /// panel opening at its epoch in the mirror. `false` when one of them was
    /// closed or opened again meanwhile: the caller restores its checkpoint
    /// and sends nothing (`stale_epoch`).
    pub fn shells_live(&self) -> bool {
        let mirror = self.opens.lock();
        Self::all_opening(&mirror, &self.shell_commits)
    }

    fn all_opening(
        mirror: &crate::collab::handles::OpensInner,
        commits: &[(String, String, u64)],
    ) -> bool {
        commits.iter().all(|(addon_id, panel_id, epoch)| {
            let panel = crate::collab::handles::PanelRef {
                addon_id: addon_id.clone(),
                panel_id: panel_id.clone(),
                epoch: *epoch,
            };
            mirror.is_live(&panel, true) && !mirror.is_live(&panel, false)
        })
    }

    /// Commits the shells of the current operation once its message is
    /// queued: under the opens lock all of them become ready in the mirror
    /// at once, and only when every one's panel is still opening at its
    /// epoch. A message that never reached the queue commits nothing
    /// ([`Self::discard_shells`]), so the mirror is never ready for a shell
    /// the browser will not get.
    pub fn commit_shells(&mut self) -> bool {
        if self.shell_commits.is_empty() {
            return true;
        }
        let commits = std::mem::take(&mut self.shell_commits);
        let mut mirror = self.opens.lock();
        let live = Self::all_opening(&mirror, &commits);
        if live {
            for (addon_id, panel_id, epoch) in &commits {
                mirror.commit_ready(addon_id, panel_id, *epoch);
            }
        }
        live
    }

    /// Forgets the shells of an operation whose message was not queued.
    pub fn discard_shells(&mut self) {
        self.shell_commits.clear();
    }

    /// Whether the panel is open at exactly `panel_epoch` with its shell
    /// committed.
    pub fn is_ready_at(&self, addon_id: &str, panel_id: &str, panel_epoch: u64) -> bool {
        self.opens.lock().is_live(
            &crate::collab::handles::PanelRef {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                epoch: panel_epoch,
            },
            false,
        )
    }

    /// Records the templates and collections of the shell just registered.
    /// Collections start with nothing delivered on this connection.
    pub fn register_shell_catalog(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        templates: HashSet<String>,
        collections: &[CollectionDecl],
        client_slots: HashSet<String>,
    ) -> Result<(), SessionError> {
        let ownership =
            self.get_panel_mut(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        ownership.declared_templates = templates;
        ownership.client_slots = client_slots;
        let reported = &ownership.reported_collections;
        ownership.collections = collections
            .iter()
            .map(|c| {
                let track = CollectionTrack::new(c, reported.get(&c.id));
                (c.id.clone(), track)
            })
            .collect();
        Ok(())
    }

    /// Takes a collection delta into what this connection holds of the
    /// collection. A refusal leaves the record unchanged, except that a delta
    /// past `max_items` stops the collection until the panel reopens.
    pub fn apply_collection_delta(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        delta: &CollectionDelta,
        source: DeltaSource,
    ) -> Result<CollectionStep, CollectionRefusal> {
        let track = self
            .get_panel_mut(addon_id, panel_id)
            .and_then(|o| o.collections.get_mut(&delta.collection_id))
            .ok_or(CollectionRefusal::NotDeclared)?;
        let resetting = delta.reset || track.reset_by.is_some();
        let step = track.apply(delta, source)?;
        if step == CollectionStep::Deliver && resetting && track.reset_by.is_none() {
            self.reopened_for.remove(&(
                addon_id.to_owned(),
                panel_id.to_owned(),
                delta.collection_id.clone(),
            ));
        }
        Ok(step)
    }

    /// Keeps a delta [`Self::apply_collection_delta`] put behind a reset until
    /// [`Self::next_waiting_delta`] hands it out. `bytes` is its encoded size.
    pub fn hold_collection_delta(&mut self, item: OutboxItem, source: DeltaSource, bytes: usize) {
        let UiPayload::CollectionDelta(delta) = &item.payload else {
            return;
        };
        let seq = delta.seq;
        let (addon_id, panel_id, collection_id) = (
            delta.addon_id.clone(),
            delta.panel_id.clone(),
            delta.collection_id.clone(),
        );
        if let Some(track) = self
            .get_panel_mut(&addon_id, &panel_id)
            .and_then(|o| o.collections.get_mut(&collection_id))
        {
            track.hold(WaitingWindow {
                item: Arc::new(item),
                seq,
                bytes,
                source,
            });
        }
    }

    /// The next delta whose reset has arrived meanwhile, in arrival order.
    pub fn next_waiting_delta(&mut self, addon_id: &str) -> Option<(OutboxItem, DeltaSource)> {
        self.open_panels
            .iter_mut()
            .filter(|p| p.addon_id == addon_id)
            .flat_map(|p| p.ownership.collections.values_mut())
            .find_map(CollectionTrack::next_waiting)
            .map(|w| (Arc::unwrap_or_clone(w.item), w.source))
    }

    /// Whether the collection misses something nothing on its way brings, once
    /// [`Self::next_waiting_delta`] has no more to hand out.
    pub fn collection_torn(&self, addon_id: &str, panel_id: &str, collection_id: &str) -> bool {
        self.get_panel(addon_id, panel_id)
            .and_then(|o| o.collections.get(collection_id))
            .is_some_and(CollectionTrack::is_torn)
    }

    /// `call` returned, trapped or was cut off: a panel it left with half a
    /// reset is reset. `opened` is the panel and epoch the call opened: one
    /// with windows waiting for a first reset the open did not send is reset
    /// as well. Each collection asks for that once until a reset of it
    /// completes; after that a later sender (a job) may still send the reset,
    /// and the next window past half a reset is a gap. Returns the panels to
    /// release.
    pub fn end_call(
        &mut self,
        addon_id: &str,
        call: CallId,
        opened: Option<(&str, u64)>,
    ) -> Vec<ClosedPanel> {
        let mut unfinished = Vec::new();
        for panel in self
            .open_panels
            .iter_mut()
            .filter(|p| p.addon_id == addon_id)
        {
            let opened = opened == Some((panel.panel_id.as_str(), panel.ownership.panel_epoch));
            for (id, track) in &mut panel.ownership.collections {
                let torn = track.end_call(call) && track.is_torn();
                let unfilled = opened && track.cursor.is_none() && !track.waiting.is_empty();
                if torn || unfilled {
                    unfinished.push((addon_id.to_owned(), panel.panel_id.clone(), id.clone()));
                }
            }
        }
        let mut released = Vec::new();
        for key in unfinished {
            let (panel_id, collection_id) = (key.1.clone(), key.2.clone());
            if self.reopened_for.insert(key) {
                released.extend(self.reset_panel(addon_id, &panel_id, COLLECTION_GAP));
            } else {
                tracing::warn!(
                    addon = %addon_id,
                    panel = %panel_id,
                    collection = %collection_id,
                    "a call ended again without completing the collection's reset"
                );
            }
        }
        released
    }

    /// Closes a panel whose browser copy can no longer be brought up to date
    /// by further messages, and tells the browser to open it again. Returns
    /// the panels to release: this one, and all of them when the reset itself
    /// overflowed the outbox.
    pub fn reset_panel(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        reason: &str,
    ) -> Vec<ClosedPanel> {
        let Some(closed) = self.close_panel(addon_id, panel_id) else {
            return Vec::new();
        };
        let reset = OutboxItem {
            payload: UiPayload::PanelReset(PanelReset {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                new_panel_epoch: allocate_panel_epoch(),
                reason: reason.to_owned(),
            }),
            correlation_id: None,
            basis_seq: None,
        };
        let mut released = vec![closed];
        if let EnqueueOutcome::Overflowed(more) = self.enqueue(reset) {
            released.extend(more);
        }
        released
    }

    /// Checks that `slot_id` belongs to the declared slots of the given panel.
    pub fn validate_slot_ownership(
        &self,
        addon_id: &str,
        panel_id: &str,
        slot_id: &str,
    ) -> Result<(), SessionError> {
        let ownership =
            self.get_panel(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        if !ownership.declared_slots.contains(slot_id) {
            return Err(SessionError::SlotOwnershipViolation {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                slot_id: slot_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Checks that the addon may write the content of `slot_id`: a declared
    /// slot the shell did not give to the client.
    pub fn validate_slot_write(
        &self,
        addon_id: &str,
        panel_id: &str,
        slot_id: &str,
    ) -> Result<(), SessionError> {
        self.validate_slot_ownership(addon_id, panel_id, slot_id)?;
        if self
            .get_panel(addon_id, panel_id)
            .is_some_and(|o| o.client_slots.contains(slot_id))
        {
            return Err(SessionError::SlotOwnedByClient {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                slot_id: slot_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Takes the next state revision of a panel: returns `(base, new)` with
    /// `new = base + 1` and records `new` as current. The host assigns
    /// revisions so they stay a gap-free chain per connection, whatever the
    /// addon put in the message.
    pub fn next_state_revision(
        &mut self,
        addon_id: &str,
        panel_id: &str,
    ) -> Result<(u64, u64), SessionError> {
        let ownership =
            self.get_panel_mut(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        let base = ownership.state_revision;
        ownership.state_revision = base + 1;
        Ok((base, base + 1))
    }

    /// Checks that `action_id` is among the panel's declared actions and
    /// returns the lane it runs on.
    pub fn validate_action(
        &self,
        addon_id: &str,
        panel_id: &str,
        action_id: &str,
    ) -> Result<ActionLane, SessionError> {
        let ownership =
            self.get_panel(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        ownership
            .declared_actions
            .get(action_id)
            .copied()
            .ok_or_else(|| SessionError::ActionNotDeclared {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                action_id: action_id.to_owned(),
            })
    }

    /// Adds action_ids to a panel's declared set. Called when SlotContent
    /// pushes components with handlers not present in the original layout; a
    /// re-declared action takes the lane of its newest declaration.
    pub fn extend_declared_actions(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        new_actions: HashMap<String, ActionLane>,
    ) {
        if let Some(idx) = self.find_panel(addon_id, panel_id) {
            self.open_panels[idx]
                .ownership
                .declared_actions
                .extend(new_actions);
        }
    }

    /// Enforces §8.3 for a state write by the addon: no path under a root of
    /// `RESERVED_STATE_ROOTS`. Local actions are the browser's writes and are
    /// held to their own roots by `Handler::validate_paths`.
    pub fn validate_state_path_writable(path_root: &str) -> Result<(), SessionError> {
        if RESERVED_STATE_ROOTS.contains(&path_root) {
            return Err(SessionError::ReservedNamespace {
                path_root: path_root.to_owned(),
            });
        }
        Ok(())
    }

    /// Validates that the addon has at least one open panel whose
    /// `declared_event_publish` patterns match the given topic segments.
    pub fn validate_event_publish(
        &self,
        addon_id: &str,
        topic_segments: &[(String, String)],
    ) -> Result<(), SessionError> {
        let any_match = self
            .open_panels
            .iter()
            .filter(|p| p.addon_id == addon_id)
            .any(|p| {
                p.ownership
                    .declared_event_publish
                    .iter()
                    .any(|pat| pat.matches_topic_segments(topic_segments))
            });
        if !any_match {
            return Err(SessionError::EventTopicNotDeclared {
                addon_id: addon_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Records an ephemeral state key written by a call of the panel open
    /// under `panel_epoch`, so closing that panel can drop it. Returns false
    /// when the panel is gone or already tracks the maximum number of keys.
    pub fn note_ephemeral_key(
        &mut self,
        scope: &super::state_store::StateScope,
        panel_id: &str,
        panel_epoch: u64,
        key: &str,
    ) -> bool {
        let Some(idx) = self.find_panel(&scope.addon_id, panel_id) else {
            return false;
        };
        let panel = &mut self.open_panels[idx];
        if panel.ownership.panel_epoch != panel_epoch {
            return false;
        }
        let key = (scope.org_id.clone(), key.to_owned());
        if panel.ephemeral_keys.contains(&key) {
            return true;
        }
        if panel.ephemeral_keys.len() >= MAX_TRACKED_EPHEMERAL_KEYS {
            return false;
        }
        panel.ephemeral_keys.insert(key);
        true
    }

    fn tracks_ephemeral_key(&self, addon_id: &str, key: &(String, String)) -> bool {
        self.open_panels
            .iter()
            .any(|p| p.addon_id == addon_id && p.ephemeral_keys.contains(key))
    }

    /// Consumes one UI credit. Returns `Err(CreditsExhausted)` when none
    /// remain.
    pub fn try_consume_credit(&mut self) -> Result<(), SessionError> {
        self.ui_credits.try_consume()
    }

    /// Grants additional credits to the session. Typically called by the
    /// receiver side when it has processed enough frames.
    pub fn grant_credits(&mut self, amount: u32) {
        self.ui_credits.grant(amount);
    }

    /// Returns `true` when the receiver should send a credit grant - i.e.
    /// when >=50% of the initial credits have been consumed.
    pub fn should_grant_credits(&self) -> bool {
        self.ui_credits.should_grant()
    }

    /// Declarations and revisions of every open panel, for undoing a batch
    /// whose later member was refused after earlier ones were applied.
    pub fn checkpoint(&self) -> PanelCheckpoint {
        PanelCheckpoint(
            self.open_panels
                .iter()
                .map(|p| (p.addon_id.clone(), p.panel_id.clone(), p.ownership.clone()))
                .collect(),
            self.shell_commits.len(),
        )
    }

    /// Undoes what was applied since `checkpoint`, shells waiting for their
    /// commit included: the mirror never sees them.
    pub fn restore(&mut self, checkpoint: PanelCheckpoint) {
        for (addon_id, panel_id, ownership) in checkpoint.0 {
            if let Some(idx) = self.find_panel(&addon_id, &panel_id) {
                self.open_panels[idx].ownership = ownership;
            }
        }
        self.shell_commits.truncate(checkpoint.1);
    }

    /// Highest intent of this connection whose action / panel open finished
    /// (0 before any).
    pub fn last_completed_intent(&self) -> u64 {
        self.last_completed_intent
    }

    /// Marks an intent of this connection as finished.
    pub fn complete_intent(&mut self, intent: u64) {
        if intent <= self.last_completed_intent {
            return;
        }
        self.last_completed_intent = intent;
        // Taken under the session lock, so the history stays in seq order.
        let seq = COMPLETION_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        if self.completions.len() == COMPLETION_HISTORY {
            self.evicted = self.completions.pop_front();
        }
        self.completions.push_back((seq, intent));
    }

    /// Basis stamp of a message that answers no request of this connection,
    /// from a background call that started at `mark`: the last intent that
    /// had completed by then. An intent completing while the call ran is not
    /// its basis - the call may have read the data before that action wrote.
    pub fn basis_at(&self, mark: CompletionMark) -> BackgroundBasis {
        if let Some((_, intent)) = self
            .completions
            .iter()
            .rev()
            .find(|(seq, _)| *seq <= mark.0)
        {
            return BackgroundBasis::Known(Some(*intent));
        }
        match self.evicted {
            Some((seq, intent)) if seq <= mark.0 => BackgroundBasis::Known(Some(intent)),
            Some(_) => BackgroundBasis::Expired,
            None => BackgroundBasis::Known(None),
        }
    }

    /// Queues a message for the browser. On overflow the backlog is dropped
    /// and the browser told to rebuild every panel of this connection; the
    /// numbering stays continuous because `msg_id` is taken on the way out.
    /// Host answers (acks, panel errors) survive the overflow, so no action of
    /// the page is left waiting - also when no panel is open to reset.
    pub fn enqueue(&mut self, item: OutboxItem) -> EnqueueOutcome {
        match self.outbox.push(item) {
            OutboxPush::Queued => EnqueueOutcome::Queued,
            OutboxPush::Closed => EnqueueOutcome::Closed,
            OutboxPush::Full(item) => {
                let closed = self.close_all_panels();
                let resets = closed
                    .iter()
                    .map(|panel| OutboxItem {
                        payload: UiPayload::PanelReset(PanelReset {
                            addon_id: panel.addon_id.clone(),
                            panel_id: panel.panel_id.clone(),
                            new_panel_epoch: allocate_panel_epoch(),
                            reason: "ui_queue_overflow".to_owned(),
                        }),
                        correlation_id: None,
                        basis_seq: None,
                    })
                    .collect();
                self.outbox.reset_pending(*item, resets);
                tracing::warn!(panels = closed.len(), "ui outbox overflow - panels reset");
                EnqueueOutcome::Overflowed(closed)
            }
        }
    }
}

impl Default for SessionState {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// SessionRegistry - UI sessions of every live connection
// =============================================================================

/// UI session of one authenticated connection.
pub struct UiConnection {
    pub(crate) login: OnceLock<uuid::Uuid>,
    pub connection_id: u64,
    pub user_id: String,
    /// Shared with the socket. Without an organization this connection
    /// cannot receive background messages.
    session_org: Arc<SessionOrgContext>,
    /// The session's role is `admin`. Like the launcher and `PanelOpen`, an
    /// admin sees addons hidden from their groups, so background messages
    /// reach an admin's open panel too.
    pub is_admin: bool,
    state: Mutex<SessionState>,
}

impl UiConnection {
    pub fn belongs_to(&self, user: &str, org: &str) -> bool {
        self.user_id == user && self.session_org.is_in(org)
    }

    pub fn lock(&self) -> MutexGuard<'_, SessionState> {
        self.state.lock()
    }

    /// The session state when no one holds it (tests prove work happens
    /// outside the lock).
    #[cfg(test)]
    pub fn try_lock(&self) -> Option<MutexGuard<'_, SessionState>> {
        self.state.try_lock()
    }
}

/// Process-wide registry of UI sessions, keyed by connection_id. Each
/// authenticated WS connection gets one `UiConnection` with its open panels
/// and outbox. Fine-grained Mutex per session avoids contention between
/// independent connections.
#[derive(Default)]
pub struct SessionRegistry {
    connections: RwLock<HashMap<u64, Arc<UiConnection>>>,
    /// LLM streams Core writes into panels of these connections. They end
    /// with the panel or connection they paint.
    streams: super::ui_stream::UiStreams,
    /// Completion actions Core has promised to run on these panels.
    completions: HostCompletions,
    /// Calls that sent a chunked reset, so the end of any other call costs no
    /// walk over the connections.
    resets: Mutex<HashSet<CallId>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn test_org() -> Arc<SessionOrgContext> {
        Arc::new(SessionOrgContext::fixed(
            crate::services::org::DEFAULT_ORG_ID,
        ))
    }

    /// Creates the UI session of a new connection and returns its outbox,
    /// which the connection drains onto its socket.
    pub fn register(
        &self,
        connection_id: u64,
        user_id: &str,
        is_admin: bool,
        session_org: Arc<SessionOrgContext>,
    ) -> Arc<UiOutbox> {
        let outbox = UiOutbox::new();
        let connection = Arc::new(UiConnection {
            login: OnceLock::new(),
            connection_id,
            user_id: user_id.to_owned(),
            session_org,
            is_admin,
            state: Mutex::new(SessionState::for_connection(
                outbox.clone(),
                BrowserOpens::new(connection_id),
            )),
        });
        if let Some(previous) = self.connections.write().insert(connection_id, connection) {
            previous.lock().outbox.close();
            self.streams.end_connection(connection_id);
        }
        outbox
    }

    /// Streams bound to panels of this registry's connections.
    pub fn streams(&self) -> &super::ui_stream::UiStreams {
        &self.streams
    }

    /// Completion actions of live jobs and stream bindings.
    pub fn completions(&self) -> &HostCompletions {
        &self.completions
    }

    pub fn get(&self, connection_id: u64) -> Option<Arc<UiConnection>> {
        self.connections.read().get(&connection_id).cloned()
    }

    /// The collab opens registry of a connection's session.
    pub fn opens(&self, connection_id: u64) -> Option<Arc<BrowserOpens>> {
        self.get(connection_id).map(|c| c.lock().opens.clone())
    }

    /// Removes the session of a closed connection: its outbox stops, and the
    /// ephemeral state of its panels is released.
    pub fn remove(&self, connection_id: u64) {
        let Some(connection) = self.connections.write().remove(&connection_id) else {
            return;
        };
        self.streams.end_connection(connection_id);
        let closed = {
            let mut state = connection.lock();
            state.outbox.close();
            state.close_all_panels()
        };
        self.release_closed(closed);
    }

    /// Opens a panel on a connection under a fresh process-unique epoch.
    pub fn open_panel(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
    ) -> Result<u64, SessionError> {
        let connection = self
            .get(connection_id)
            .ok_or(SessionError::NoSession { connection_id })?;
        let replaced = {
            let mut state = connection.lock();
            if state.find_panel(addon_id, panel_id).is_none()
                && state.open_panels.len() >= MAX_OPEN_PANELS_PER_CONNECTION
            {
                return Err(SessionError::TooManyPanels {
                    max: MAX_OPEN_PANELS_PER_CONNECTION,
                });
            }
            let epoch = allocate_panel_epoch();
            (epoch, state.open_panel(addon_id, panel_id, epoch))
        };
        let (epoch, replaced) = replaced;
        self.release_closed(replaced.into_iter().collect());
        Ok(epoch)
    }

    /// Closes a panel if it is still open under `panel_epoch`. An unknown
    /// connection, panel or epoch is not an error: the close may come from a
    /// page that reconnected, and its panel is already gone.
    pub fn close_panel(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
    ) -> bool {
        let Some(connection) = self.get(connection_id) else {
            return false;
        };
        let closed = connection
            .lock()
            .close_panel_epoch(addon_id, panel_id, panel_epoch);
        let found = closed.is_some();
        self.release_closed(closed.into_iter().collect());
        found
    }

    /// Closes the panel the `PanelOpen` with correlation `open_intent` opened
    /// (opening or ready): the browser gave up an open whose epoch it never
    /// learned.
    pub fn close_panel_by_intent(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
        open_intent: u64,
    ) -> bool {
        let Some(connection) = self.get(connection_id) else {
            return false;
        };
        let closed = connection
            .lock()
            .close_panel_by_intent(addon_id, panel_id, open_intent);
        let found = closed.is_some();
        self.release_closed(closed.into_iter().collect());
        found
    }

    /// Closes every open panel of `addon_id` on every connection (a swap or
    /// an unload of its runtime) and returns where they were.
    pub fn close_addon_panels(&self, addon_id: &str) -> Vec<(u64, String)> {
        let connections: Vec<Arc<UiConnection>> =
            self.connections.read().values().cloned().collect();
        let mut panels = Vec::new();
        for connection in connections {
            let closed = connection.lock().close_addon_panels(addon_id);
            panels.extend(
                closed
                    .iter()
                    .map(|p| (connection.connection_id, p.panel_id.clone())),
            );
            self.release_closed(closed);
        }
        panels
    }

    /// Ends the open panels of `addon` (every addon when `None`) on each
    /// connection whose session no longer sees it, after a write that may
    /// have hidden it. They close on Core's side, their collab handles with
    /// them, and hear `PanelError{AddonUnloaded}`: revocation takes effect
    /// at once, not at the session's next `PanelOpen`. A visibility lookup
    /// that fails keeps that panel: an outage is not a revocation, and the
    /// next refresh or the session's next `PanelOpen` decides.
    pub fn unload_hidden_panels(&self, db: &crate::db::DbPool, addon: Option<&str>) {
        let connections: Vec<Arc<UiConnection>> =
            self.connections.read().values().cloned().collect();
        for connection in connections {
            if connection.is_admin {
                continue;
            }
            // The panels as they were before the lookup: one opened after it
            // was checked by its own open, and a stale answer must not end it.
            let mut open: std::collections::BTreeMap<String, Vec<(String, u64)>> =
                std::collections::BTreeMap::new();
            for (addon_id, panel_id, epoch) in connection.lock().open_panel_epochs() {
                if addon.is_none_or(|x| x == addon_id) {
                    open.entry(addon_id).or_default().push((panel_id, epoch));
                }
            }
            for (addon_id, panels) in open {
                let visible = crate::db::repository::is_addon_visible_to_user(
                    db,
                    &addon_id,
                    &connection.user_id,
                );
                #[cfg(test)]
                visibility_hooks::after_lookup();
                match visible {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(
                            addon = %addon_id,
                            connection = connection.connection_id,
                            error = %e,
                            "visibility check failed; open panels kept until the next check"
                        );
                        continue;
                    }
                }
                self.unload_panel_epochs(&connection, &addon_id, panels);
            }
        }
    }

    /// Close and enqueue under one lock. A panel reopened since the
    /// authorization check must not receive the old epoch's terminal error.
    pub(crate) fn unload_panel_epochs(
        &self,
        connection: &UiConnection,
        addon_id: &str,
        panels: impl IntoIterator<Item = (String, u64)>,
    ) {
        let mut released = Vec::new();
        {
            let mut state = connection.lock();
            for (panel_id, epoch) in panels {
                let Some(closed) = state.close_panel_epoch(addon_id, &panel_id, epoch) else {
                    continue;
                };
                let item = OutboxItem {
                    payload: UiPayload::PanelError(PanelError {
                        addon_id: addon_id.to_owned(),
                        panel_id,
                        code: tentaflow_sdk_spec::ErrorCode::AddonUnloaded,
                        message: "addon unloaded".to_owned(),
                    }),
                    correlation_id: None,
                    basis_seq: None,
                };
                released.push(closed);
                if let EnqueueOutcome::Overflowed(reset) = state.enqueue(item) {
                    released.extend(reset);
                }
            }
        }
        self.release_closed(released);
    }

    /// Tells the browser to open again a panel Core already closed
    /// ([`Self::close_addon_panels`]), under a fresh epoch.
    pub fn reset_closed_panel(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
        reason: &str,
    ) {
        self.send_closed_panel(
            connection_id,
            UiPayload::PanelReset(PanelReset {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                new_panel_epoch: allocate_panel_epoch(),
                reason: reason.to_owned(),
            }),
        );
    }

    /// Ends a panel Core already closed because its addon's runtime is gone:
    /// a terminal `PanelError{AddonUnloaded}` the browser does not retry.
    pub fn unload_closed_panel(&self, connection_id: u64, addon_id: &str, panel_id: &str) {
        self.send_closed_panel(
            connection_id,
            UiPayload::PanelError(PanelError {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                code: tentaflow_sdk_spec::ErrorCode::AddonUnloaded,
                message: "addon unloaded".to_owned(),
            }),
        );
    }

    fn send_closed_panel(&self, connection_id: u64, payload: UiPayload) {
        let Some(connection) = self.get(connection_id) else {
            return;
        };
        let item = OutboxItem {
            payload,
            correlation_id: None,
            basis_seq: None,
        };
        let released = match connection.lock().enqueue(item) {
            EnqueueOutcome::Overflowed(closed) => closed,
            EnqueueOutcome::Queued | EnqueueOutcome::Closed => Vec::new(),
        };
        self.release_closed(released);
    }

    /// Records the intent, the locale and the reported collection cursors of
    /// the `PanelOpen` that opened the panel under `panel_epoch`: its shell gets
    /// the addon's texts in that language, and its collections start from
    /// what the browser said it holds. A panel reopened meanwhile keeps its
    /// own. A tag that is not a BCP 47
    /// shaped locale of at most [`MAX_PANEL_LOCALE_BYTES`] is recorded as
    /// none: the page controls it, and it is kept for the panel's lifetime.
    pub fn set_panel_context(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
        open_intent: u64,
        locale: &str,
        cursors: &[CollectionCursor],
    ) {
        let Some(connection) = self.get(connection_id) else {
            return;
        };
        let mut state = connection.lock();
        if let Some(ownership) = state
            .get_panel_mut(addon_id, panel_id)
            .filter(|o| o.panel_epoch == panel_epoch)
        {
            ownership.open_intent = Some(open_intent);
            ownership.locale = is_panel_locale(locale).then(|| locale.to_owned());
            ownership.reported_collections = cursors
                .iter()
                .map(|c| (c.collection_id.clone(), (c.seq, c.origin)))
                .collect();
        }
    }

    /// Connections of any of `users` that have the addon's panel open (any
    /// panel of the addon when `panel_id` is `None`), in connection order.
    pub fn connections_with_panel(
        &self,
        users: &[&str],
        org_id: &str,
        addon_id: &str,
        panel_id: Option<&str>,
    ) -> Vec<Arc<UiConnection>> {
        let candidates: Vec<Arc<UiConnection>> = self
            .connections
            .read()
            .values()
            .filter(|c| users.contains(&c.user_id.as_str()))
            .cloned()
            .collect();
        // The organization last, and with no lock held: it may have to be read
        // from the database.
        let mut found: Vec<Arc<UiConnection>> = candidates
            .into_iter()
            .filter(|c| {
                let state = c.lock();
                match panel_id {
                    Some(panel_id) => state.get_panel(addon_id, panel_id).is_some(),
                    None => state.has_open_panel_for_addon(addon_id),
                }
            })
            .filter(|c| c.session_org.is_in(org_id))
            .collect();
        found.sort_by_key(|c| c.connection_id);
        found
    }

    /// Notes that `call` sends a collection reset in chunks.
    pub fn note_chunked_reset(&self, call: CallId) {
        self.resets.lock().insert(call);
    }

    /// Settles what `call` left unfinished on the panels it painted (see
    /// [`SessionState::end_call`]): those of `connection_id`, or of every
    /// connection for a background call. Called with no session lock held.
    pub fn end_call(&self, addon_id: &str, call: CallId, connection_id: Option<u64>) {
        if !self.resets.lock().remove(&call) {
            return;
        }
        let connections: Vec<Arc<UiConnection>> = match connection_id {
            Some(id) => self.get(id).into_iter().collect(),
            None => self.connections.read().values().cloned().collect(),
        };
        for connection in connections {
            let released = connection.lock().end_call(addon_id, call, None);
            self.release_closed(released);
        }
    }

    /// [`Self::end_call`] of a `PanelOpen` that rendered its panel.
    pub fn end_panel_open(&self, addon_id: &str, stamp: &UiCallStamp) {
        let call = stamp.ticket.call();
        self.resets.lock().remove(&call);
        if let Some(connection) = self.get(stamp.connection_id) {
            let opened = Some((stamp.panel_id.as_str(), stamp.panel_epoch));
            let released = connection.lock().end_call(addon_id, call, opened);
            self.release_closed(released);
        }
    }

    /// Ends the streams bound to the closed panels and drops the ephemeral
    /// state keys their calls wrote, except a key another still-open panel of
    /// the same addon wrote too. Called with no session lock held.
    pub fn release_closed(&self, closed: Vec<ClosedPanel>) {
        self.streams.end_panels(&closed);
        if closed.iter().all(|p| p.ephemeral_keys.is_empty()) {
            return;
        }
        let connections: Vec<Arc<UiConnection>> =
            self.connections.read().values().cloned().collect();
        let store = super::state_store::AddonStateStore::global();
        for panel in closed {
            for key in panel.ephemeral_keys {
                let shared = connections
                    .iter()
                    .any(|c| c.lock().tracks_ephemeral_key(&panel.addon_id, &key));
                if !shared {
                    let (org_id, key) = key;
                    let scope = super::state_store::StateScope::new(&panel.addon_id, &org_id);
                    store.delete_ephemeral(&scope, &key);
                }
            }
        }
    }
}

/// Whether a UI session may see `addon_id`, the rule the launcher filters its
/// tiles by: an admin session sees every addon, anyone else the addons
/// visible to their groups. `PanelOpen` and every fan-out of a background
/// message use this one predicate, so a panel an admin may open also gets
/// the messages meant for it. A failed lookup hides the addon.
pub fn session_sees_addon(
    db: &crate::db::DbPool,
    addon_id: &str,
    user_id: &str,
    is_admin: bool,
) -> bool {
    if is_admin {
        return true;
    }
    crate::db::repository::is_addon_visible_to_user(db, addon_id, user_id).unwrap_or_else(|e| {
        tracing::warn!(addon = %addon_id, error = %e, "addon visibility check failed");
        false
    })
}

// =============================================================================
// Host completions - completion actions Core has promised to run
// =============================================================================

/// The completion action of one live job or stream binding: the panel of a
/// user it runs on and its action id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CompletionKey {
    org_id: String,
    addon_id: String,
    user_id: String,
    panel_id: String,
    action_id: String,
}

type CompletionCounts = Arc<Mutex<HashMap<CompletionKey, usize>>>;

/// Completion actions of live jobs and stream bindings, from the moment the
/// job starts or the stream binds until the completion has run or will no
/// longer run. A browser `Action` naming one of them is refused: Core alone
/// calls a completion, and an addon that later declared the same id in a
/// slot must not let the page call it with forged params.
#[derive(Default)]
pub struct HostCompletions {
    counts: CompletionCounts,
}

impl HostCompletions {
    /// Records a promised completion; it stays live while the returned claim
    /// (or a clone of its `Arc`) exists.
    pub fn claim(
        &self,
        org_id: &str,
        addon_id: &str,
        user_id: &str,
        panel_id: &str,
        action_id: &str,
    ) -> Arc<CompletionClaim> {
        let key = CompletionKey {
            org_id: org_id.to_owned(),
            addon_id: addon_id.to_owned(),
            user_id: user_id.to_owned(),
            panel_id: panel_id.to_owned(),
            action_id: action_id.to_owned(),
        };
        *self.counts.lock().entry(key.clone()).or_insert(0) += 1;
        Arc::new(CompletionClaim {
            counts: Arc::clone(&self.counts),
            key,
        })
    }

    /// Whether `action_id` of the user's panel is a live completion action.
    pub fn is_live(
        &self,
        org_id: &str,
        addon_id: &str,
        user_id: &str,
        panel_id: &str,
        action_id: &str,
    ) -> bool {
        let key = CompletionKey {
            org_id: org_id.to_owned(),
            addon_id: addon_id.to_owned(),
            user_id: user_id.to_owned(),
            panel_id: panel_id.to_owned(),
            action_id: action_id.to_owned(),
        };
        self.counts.lock().contains_key(&key)
    }
}

/// One live completion (see [`HostCompletions::claim`]); dropping it ends it.
pub struct CompletionClaim {
    counts: CompletionCounts,
    key: CompletionKey,
}

impl std::fmt::Debug for CompletionClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompletionClaim")
            .field("addon_id", &self.key.addon_id)
            .field("panel_id", &self.key.panel_id)
            .field("action_id", &self.key.action_id)
            .finish()
    }
}

impl PartialEq for CompletionClaim {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Drop for CompletionClaim {
    fn drop(&mut self) {
        let mut counts = self.counts.lock();
        if let Some(count) = counts.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.key);
            }
        }
    }
}

// =============================================================================
// Global SessionRegistry - accessible from host functions without threading
// through AddonState.
// =============================================================================

static GLOBAL_SESSION_REGISTRY: OnceLock<Arc<SessionRegistry>> = OnceLock::new();

/// Initializes the process-wide global registry. Called once at server startup.
pub fn init_global_registry(registry: Arc<SessionRegistry>) {
    if GLOBAL_SESSION_REGISTRY.set(registry).is_err() {
        tracing::warn!("init_global_registry called twice - ignoring second call");
    }
}

/// A point where a test changes the panels of a session between the
/// visibility lookup of [`SessionRegistry::unload_hidden_panels`] and its
/// closing of what the lookup hid.
#[cfg(test)]
pub(crate) mod visibility_hooks {
    use std::cell::RefCell;

    thread_local! {
        static AFTER_LOOKUP: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs, once, right after the next visibility lookup on this thread.
    pub(crate) fn set_after_lookup(hook: impl FnOnce() + 'static) {
        AFTER_LOOKUP.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn after_lookup() {
        if let Some(hook) = AFTER_LOOKUP.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }
}

/// Returns the process-wide global registry (None before `init_global_registry`).
pub fn global_registry() -> Option<&'static Arc<SessionRegistry>> {
    GLOBAL_SESSION_REGISTRY.get()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::protocol::ui::panel::PanelReady;

    fn lanes(actions: &[&str]) -> HashMap<String, ActionLane> {
        actions
            .iter()
            .map(|a| (a.to_string(), ActionLane::Serial))
            .collect()
    }

    fn register_plain_shell(state: &mut SessionState, addon: &str, panel: &str, epoch: u64) {
        state
            .register_shell(
                addon,
                panel,
                epoch,
                HashSet::new(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap();
    }

    fn ready(n: u64) -> OutboxItem {
        OutboxItem {
            payload: UiPayload::PanelReady(PanelReady {
                addon_id: "a".into(),
                panel_id: "p".into(),
                panel_epoch: n,
                first_paint_ms: 0,
            }),
            correlation_id: Some(n),
            basis_seq: Some(n),
        }
    }

    fn decode(bytes: &[u8]) -> Envelope<UiPayload> {
        minicbor::decode(bytes).unwrap()
    }

    #[test]
    fn open_close_panel_lifecycle() {
        let mut state = SessionState::new();
        assert!(state.open_panel("addon-a", "main", 7).is_none());
        assert_eq!(state.get_panel("addon-a", "main").unwrap().panel_epoch, 7);

        let closed = state.close_panel("addon-a", "main").unwrap();
        assert_eq!(closed.panel_epoch, 7);
        assert!(state.get_panel("addon-a", "main").is_none());
    }

    #[test]
    fn close_nonexistent_panel_returns_none() {
        let mut state = SessionState::new();
        assert!(state.close_panel("nope", "nope").is_none());
    }

    #[test]
    fn slot_ownership_valid_and_violation() {
        let mut state = SessionState::new();
        state.open_panel("addon-a", "main", 1);
        let slots: HashSet<String> = ["content".to_owned(), "sidebar".to_owned()].into();
        state
            .register_shell(
                "addon-a",
                "main",
                1,
                slots,
                HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap();

        assert!(state
            .validate_slot_ownership("addon-a", "main", "content")
            .is_ok());
        let err = state
            .validate_slot_ownership("addon-a", "main", "other")
            .unwrap_err();
        assert!(matches!(err, SessionError::SlotOwnershipViolation { .. }));
    }

    #[test]
    fn reserved_slot_prefix_rejected() {
        let mut state = SessionState::new();
        state.open_panel("addon-a", "main", 1);
        let err = state
            .register_shell(
                "addon-a",
                "main",
                1,
                ["__shell:nav".to_owned()].into(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap_err();
        assert!(matches!(err, SessionError::ReservedSlotPrefix { .. }));
    }

    #[test]
    fn host_assigned_revisions_form_a_chain() {
        let mut state = SessionState::new();
        state.open_panel("addon-a", "main", 1);
        assert_eq!(
            state.next_state_revision("addon-a", "main").unwrap(),
            (0, 1)
        );
        assert_eq!(
            state.next_state_revision("addon-a", "main").unwrap(),
            (1, 2)
        );
        assert!(matches!(
            state.next_state_revision("addon-a", "other"),
            Err(SessionError::PanelNotOpen { .. })
        ));
    }

    #[test]
    fn reserved_namespace_enforcement() {
        for root in RESERVED_STATE_ROOTS {
            let err = SessionState::validate_state_path_writable(root).unwrap_err();
            assert!(matches!(err, SessionError::ReservedNamespace { .. }));
        }
        for root in ["__ui", "__item", "__committed"] {
            assert!(RESERVED_STATE_ROOTS.contains(&root));
        }
        assert!(SessionState::validate_state_path_writable("items").is_ok());
        // Strict equality, never a prefix.
        assert!(SessionState::validate_state_path_writable("__ui.x").is_ok());
    }

    /// Two senders of one collection.
    const FEED: DeltaSource = DeltaSource {
        call: CallId(u64::MAX),
        waited: None,
    };
    const TICK: DeltaSource = DeltaSource {
        call: CallId(u64::MAX - 1),
        waited: None,
    };

    /// A window of `source` put behind a reset.
    fn behind(source: DeltaSource) -> Result<CollectionStep, CollectionRefusal> {
        Ok(CollectionStep::Hold(DeltaSource {
            waited: Some(false),
            ..source
        }))
    }

    fn delta(base: u64, seq: u64, reset: bool, ids: &[&str], removes: &[&str]) -> CollectionDelta {
        use tentaflow_sdk_spec::protocol::value::Value;
        CollectionDelta {
            origin: None,
            addon_id: "a".into(),
            panel_id: "p".into(),
            panel_epoch: 0,
            collection_id: "rows".into(),
            base_seq: base,
            seq,
            upserts: ids
                .iter()
                .map(|id| Value::Map(vec![(Value::Text("id".into()), Value::Text((*id).into()))]))
                .collect(),
            removes: removes.iter().map(|r| (*r).to_owned()).collect(),
            reset,
            final_chunk: true,
        }
    }

    /// A panel whose `PanelOpen` reported a cursor for `rows` when
    /// `reported`, as a reopen within the page does; a cold open reports none.
    fn panel_with_rows_opened(max_items: u32, reported: bool) -> SessionState {
        let mut state = SessionState::new();
        state.open_panel("a", "p", 1);
        if reported {
            state
                .get_panel_mut("a", "p")
                .unwrap()
                .reported_collections
                .insert("rows".into(), (1, None));
        }
        register_plain_shell(&mut state, "a", "p", 1);
        state
            .register_shell_catalog(
                "a",
                "p",
                HashSet::new(),
                &[CollectionDecl {
                    id: "rows".into(),
                    max_items,
                    derive: None,
                }],
                HashSet::new(),
            )
            .unwrap();
        state
    }

    fn panel_with_rows(max_items: u32) -> SessionState {
        panel_with_rows_opened(max_items, true)
    }

    // Regression: on a cold open a background delta delivered between the
    // shell and the open's reset made the browser reopen the panel, which
    // superseded the open still rendering - dozens of times in a row.
    #[test]
    fn a_cold_panel_takes_no_deltas_before_its_reset() {
        let mut state = panel_with_rows_opened(100, false);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(7, 8, false, &["x"], &[]), TICK),
            behind(TICK)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 8, true, &["x"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["y"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
    }

    #[test]
    fn collection_deltas_must_continue_what_the_connection_holds() {
        let mut state = panel_with_rows(100);
        // The first delta continues the browser's own cursor.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(7, 8, false, &["x"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["y"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["y"], &[]), FEED),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(10, 11, false, &["z"], &[]), FEED),
            Err(CollectionRefusal::Gap)
        );
        // A reset starts over from any cursor.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 20, true, &["z"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        let mut other = delta(20, 21, false, &[], &[]);
        other.collection_id = "other".into();
        assert_eq!(
            state.apply_collection_delta("a", "p", &other, FEED),
            Err(CollectionRefusal::NotDeclared)
        );
    }

    /// An action reply and a background tick send windows of one feed clock
    /// that overlap; each one covering the cursor applies, an older one that
    /// arrives late is skipped, and only a window starting past the cursor
    /// is a gap.
    #[test]
    fn overlapping_windows_of_two_senders_continue_the_collection() {
        let mut state = panel_with_rows(100);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 5, true, &["a", "b"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        // The action wrote seq 6 and 7 and sends everything after 4.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(4, 7, false, &["b", "c"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        // The tick read from its own mark 5 up to 8.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(5, 8, false, &["c", "d"], &["a"]), FEED),
            Ok(CollectionStep::Deliver)
        );
        // A delta built before both arrives last: the connection holds it.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(5, 6, false, &["a"], &[]), FEED),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(3, 8, false, &["a"], &[]), FEED),
            Ok(CollectionStep::AlreadyHeld)
        );
        // Changes 9..=10 never reached this connection.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(10, 11, false, &["e"], &[]), FEED),
            Err(CollectionRefusal::Gap)
        );
        // The refused gap left the cursor where it was.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["e"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
    }

    /// A reset in chunks 349..=352 with a tick's window (320, 352] arriving
    /// between chunks 350 and 351. Delivering the window would move the
    /// cursor to 352 and skip chunks 351/352 as held, losing their items for
    /// good; it waits behind the reset instead, whose own chunks continue.
    #[test]
    fn a_chunked_reset_is_not_continued_by_another_senders_window() {
        let mut state = panel_with_rows(100);
        let chunk = |base, seq, reset, last, ids: &[&str]| CollectionDelta {
            final_chunk: last,
            ..delta(base, seq, reset, ids, &[])
        };
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 300, true, &["old"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(348, 349, true, false, &["a"]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(349, 350, false, false, &["b"]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(320, 352, false, true, &["b"]), TICK),
            behind(TICK)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(350, 351, false, false, &["c"]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(351, 352, false, true, &["d"]), FEED),
            Ok(CollectionStep::Deliver)
        );
        // The reset is complete: the same window is now simply held, and a
        // late, older reset from another sender changes nothing.
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(320, 352, false, true, &["b"]), FEED),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(339, 340, true, true, &["x"]), FEED),
            Ok(CollectionStep::AlreadyHeld)
        );
        // Windows reaching back to the cursor apply again.
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(330, 353, false, true, &["e"]), FEED),
            Ok(CollectionStep::Deliver)
        );
    }

    /// The first delta after `PanelOpen` has no Core cursor, yet a reset it
    /// opens is a transaction all the same.
    #[test]
    fn the_first_reset_of_a_session_is_a_transaction_too() {
        let mut state = panel_with_rows(100);
        let chunk = |base, seq, reset, last| CollectionDelta {
            final_chunk: last,
            ..delta(base, seq, reset, &["a"], &[])
        };
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(9, 10, true, false), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(5, 12, false, true), TICK),
            behind(TICK)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(10, 11, false, true), FEED),
            Ok(CollectionStep::Deliver)
        );
    }

    #[test]
    fn a_new_store_can_replace_an_incomplete_reset_with_a_lower_clock() {
        let mut state = panel_with_rows_opened(1, false);
        let mut early = delta(105, 106, false, &["old"], &[]);
        early.origin = Some(5);
        let Ok(CollectionStep::Hold(source)) = state.apply_collection_delta("a", "p", &early, TICK)
        else {
            panic!("a cold panel must wait for its reset");
        };
        state.hold_collection_delta(
            OutboxItem {
                payload: UiPayload::CollectionDelta(early),
                correlation_id: None,
                basis_seq: None,
            },
            source,
            WAITING_WINDOWS_MAX_BYTES + 1,
        );
        let mut partial = delta(0, 100, true, &["first"], &[]);
        partial.origin = Some(7);
        partial.final_chunk = false;
        assert_eq!(
            state.apply_collection_delta("a", "p", &partial, FEED),
            Ok(CollectionStep::Deliver)
        );
        let panel = state.get_panel("a", "p").unwrap();
        assert_eq!(panel.resume_cursor("rows", Some(7)), None);
        let mut foreign = delta(1, 2, false, &["second"], &[]);
        foreign.origin = Some(9);
        assert_eq!(
            state.apply_collection_delta("a", "p", &foreign, TICK),
            Err(CollectionRefusal::Gap)
        );
        assert_eq!(
            state.get_panel("a", "p").unwrap().collections["rows"].dropped_to,
            0
        );
        let mut moved = delta(0, 2, true, &["second"], &[]);
        moved.origin = Some(9);
        assert_eq!(
            state.apply_collection_delta("a", "p", &moved, TICK),
            Ok(CollectionStep::Deliver)
        );
        let panel = state.get_panel("a", "p").unwrap();
        assert_eq!(panel.resume_cursor("rows", Some(7)), None);
        assert_eq!(panel.resume_cursor("rows", Some(9)), Some((2, true)));
        assert!(!state.collection_torn("a", "p", "rows"));
        let mut foreign = delta(1, 101, false, &["first"], &[]);
        foreign.origin = Some(7);
        assert_eq!(
            state.apply_collection_delta("a", "p", &foreign, FEED),
            Err(CollectionRefusal::Gap)
        );
    }

    /// A catch-up after a reload continues the cursor the browser reported;
    /// the next windows overlap it like any other sender's.
    #[test]
    fn a_catch_up_delta_continues_the_browser_cursor() {
        let mut state = panel_with_rows(100);
        let reported = &mut state.get_panel_mut("a", "p").unwrap().reported_collections;
        reported.insert("rows".into(), (42, None));
        reported.insert("undeclared".into(), (99, None));
        let panel = state.get_panel("a", "p").unwrap();
        assert_eq!(panel.server_collections().collect::<Vec<_>>(), ["rows"]);
        assert_eq!(panel.resume_cursor("undeclared", None), None);
        assert_eq!(panel.resume_cursor("rows", None), Some((42, false)));
        assert_eq!(panel.resume_cursor("rows", Some(88)), None);
        assert_eq!(
            state.apply_collection_delta(
                "a",
                "p",
                &delta(42, 45, false, &["x", "y"], &["z"]),
                FEED
            ),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(43, 46, false, &["y"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(44, 45, false, &["x"], &[]), FEED),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state
                .get_panel("a", "p")
                .unwrap()
                .resume_cursor("rows", None),
            Some((46, true))
        );
    }

    /// An item repeated by overlapping windows is one item for `max_items`.
    #[test]
    fn overlapping_windows_count_a_repeated_item_once() {
        let mut state = panel_with_rows(3);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 2, true, &["a", "b"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(1, 3, false, &["b", "c"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(2, 4, false, &["c", "a"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(3, 5, false, &["c", "d"], &[]), FEED),
            Err(CollectionRefusal::TooManyItems)
        );
    }

    #[test]
    fn a_derived_collection_takes_no_deltas() {
        use tentaflow_sdk_spec::protocol::ui::collection::CollectionDerive;
        let mut state = SessionState::new();
        state.open_panel("a", "p", 1);
        register_plain_shell(&mut state, "a", "p", 1);
        state
            .register_shell_catalog(
                "a",
                "p",
                HashSet::new(),
                &[
                    CollectionDecl {
                        id: "notes".into(),
                        max_items: 10,
                        derive: None,
                    },
                    CollectionDecl {
                        id: "rows".into(),
                        max_items: 10,
                        derive: Some(CollectionDerive {
                            source: "notes".into(),
                            field: "tags".into(),
                            conditions: Vec::new(),
                        }),
                    },
                ],
                HashSet::new(),
            )
            .unwrap();
        assert!(state
            .get_panel("a", "p")
            .is_some_and(|o| o.declares_collection("rows")));
        for d in [
            delta(0, 1, true, &["x"], &[]),
            delta(1, 2, false, &["y"], &[]),
        ] {
            assert_eq!(
                state.apply_collection_delta("a", "p", &d, FEED),
                Err(CollectionRefusal::Derived)
            );
        }
        let mut source = delta(0, 1, true, &["n"], &[]);
        source.collection_id = "notes".into();
        assert_eq!(
            state.apply_collection_delta("a", "p", &source, FEED),
            Ok(CollectionStep::Deliver)
        );
    }

    #[test]
    fn collection_max_items_counts_what_the_connection_holds() {
        let mut state = panel_with_rows(3);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 1, true, &["a", "b"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        // Replacing an item and removing one keeps the count within bounds.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(1, 2, false, &["a", "c"], &["b"]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(2, 3, false, &["d"], &[]), FEED),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(3, 4, false, &["e"], &[]), FEED),
            Err(CollectionRefusal::TooManyItems)
        );
        // The browser lacks that delta: nothing more until it reopens.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 5, true, &["a"], &[]), FEED),
            Err(CollectionRefusal::Poisoned)
        );
    }

    #[test]
    fn a_reset_panel_is_closed_and_the_browser_told_to_reopen_it() {
        let mut state = panel_with_rows(3);
        let outbox = state.outbox().clone();
        let released = state.reset_panel("a", "p", "collection_gap");
        assert_eq!(released.len(), 1);
        assert!(state.get_panel("a", "p").is_none());
        match decode(&outbox.pop_encoded().unwrap()).payload {
            UiPayload::PanelReset(r) => assert_eq!(r.reason, "collection_gap"),
            other => panic!("expected PanelReset, got {other:?}"),
        }
        assert!(state.reset_panel("a", "p", "collection_gap").is_empty());
    }

    /// The page chooses the locale; only a BCP 47 shaped tag of at most
    /// 16 bytes is kept, anything else is no locale (English texts).
    #[test]
    fn a_panel_locale_must_look_like_a_locale() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, "notes", "main").unwrap();
        let recorded = |tag: &str| {
            reg.set_panel_context(1, "notes", "main", epoch, 1, tag, &[]);
            reg.get(1)
                .unwrap()
                .lock()
                .get_panel("notes", "main")
                .unwrap()
                .locale
                .clone()
        };
        assert_eq!(recorded("pl-PL"), Some("pl-PL".into()));
        assert_eq!(recorded("zh-Hant-TW"), Some("zh-Hant-TW".into()));
        for bad in [
            "",
            "pl_PL",
            "../../etc",
            "pl--PL",
            "a-verylongsubtag",
            "x".repeat(17).as_str(),
        ] {
            assert_eq!(recorded(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn host_reserved_params_spare_only_the_ui_root() {
        for key in [
            "__panel_epoch",
            "__job_id",
            "__host_completion",
            "__",
            "__uix",
            "__ui_",
        ] {
            assert!(is_host_reserved_param(key), "{key}");
        }
        for key in ["__ui", "__ui.tree_selected", "__ui.split.0", "text", "_x"] {
            assert!(!is_host_reserved_param(key), "{key}");
        }
    }

    #[test]
    fn a_completion_claim_lives_until_its_last_clone_drops() {
        let completions = HostCompletions::default();
        let first = completions.claim("org", "a", "u", "p", "done");
        let second = completions.claim("org", "a", "u", "p", "done");
        let shared = Arc::clone(&first);
        assert!(completions.is_live("org", "a", "u", "p", "done"));
        assert!(!completions.is_live("other-org", "a", "u", "p", "done"));
        assert!(!completions.is_live("org", "a", "other", "p", "done"));
        drop(first);
        drop(second);
        assert!(
            completions.is_live("org", "a", "u", "p", "done"),
            "a clone still holds it"
        );
        drop(shared);
        assert!(!completions.is_live("org", "a", "u", "p", "done"));
    }

    #[test]
    fn panel_locale_is_kept_for_the_open_epoch_only() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, "notes", "main").unwrap();
        reg.set_panel_context(1, "notes", "main", epoch + 1, 1, "de", &[]);
        assert_eq!(
            reg.get(1)
                .unwrap()
                .lock()
                .get_panel("notes", "main")
                .unwrap()
                .locale,
            None
        );
        reg.set_panel_context(1, "notes", "main", epoch, 1, "pl", &[]);
        assert_eq!(
            reg.get(1)
                .unwrap()
                .lock()
                .get_panel("notes", "main")
                .unwrap()
                .locale
                .as_deref(),
            Some("pl")
        );
    }

    #[test]
    fn credit_consumption_and_exhaustion() {
        let mut state = SessionState::new();
        for _ in 0..INITIAL_UI_CREDITS {
            state.try_consume_credit().unwrap();
        }
        let err = state.try_consume_credit().unwrap_err();
        assert!(matches!(err, SessionError::CreditsExhausted));
    }

    #[test]
    fn credit_grant_and_should_grant_threshold() {
        let mut state = SessionState::new();
        for _ in 0..(INITIAL_UI_CREDITS / 2 - 1) {
            state.try_consume_credit().unwrap();
        }
        assert!(!state.should_grant_credits());
        state.try_consume_credit().unwrap();
        assert!(state.should_grant_credits());
        state.grant_credits(INITIAL_UI_CREDITS);
        assert!(!state.should_grant_credits());
    }

    #[test]
    fn grant_credits_saturates() {
        let mut state = SessionState::new();
        state.grant_credits(u32::MAX);
        state.grant_credits(1);
        assert!(state.try_consume_credit().is_ok());
    }

    #[test]
    fn action_validation_returns_the_declared_lane() {
        let mut state = SessionState::new();
        state.open_panel("addon-a", "main", 1);
        let mut actions = lanes(&["save"]);
        actions.insert("search".into(), ActionLane::Latest);
        state
            .register_shell(
                "addon-a",
                "main",
                1,
                HashSet::new(),
                actions,
                Vec::new(),
                Vec::new(),
            )
            .unwrap();

        assert_eq!(
            state.validate_action("addon-a", "main", "save").unwrap(),
            ActionLane::Serial
        );
        assert_eq!(
            state.validate_action("addon-a", "main", "search").unwrap(),
            ActionLane::Latest
        );
        let err = state
            .validate_action("addon-a", "main", "hack")
            .unwrap_err();
        assert!(matches!(err, SessionError::ActionNotDeclared { .. }));

        // A later declaration of the same action decides its lane.
        let mut again = HashMap::new();
        again.insert("save".to_owned(), ActionLane::Latest);
        state.extend_declared_actions("addon-a", "main", again);
        assert_eq!(
            state.validate_action("addon-a", "main", "save").unwrap(),
            ActionLane::Latest
        );
    }

    #[test]
    fn register_shell_epoch_mismatch_and_double_registration() {
        let mut state = SessionState::new();
        state.open_panel("addon-a", "main", 3);
        let err = state
            .register_shell(
                "addon-a",
                "main",
                999,
                HashSet::new(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap_err();
        assert!(matches!(err, SessionError::EpochMismatch { .. }));

        register_plain_shell(&mut state, "addon-a", "main", 3);
        let err = state
            .register_shell(
                "addon-a",
                "main",
                3,
                HashSet::new(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap_err();
        assert!(matches!(err, SessionError::ShellAlreadyRegistered { .. }));
    }

    #[test]
    fn register_shell_panel_not_open() {
        let mut state = SessionState::new();
        let err = state
            .register_shell(
                "addon-a",
                "main",
                1,
                HashSet::new(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap_err();
        assert!(matches!(err, SessionError::PanelNotOpen { .. }));
    }

    #[test]
    fn validate_on_nonexistent_panel() {
        let state = SessionState::new();
        assert!(matches!(
            state.validate_slot_ownership("x", "y", "z"),
            Err(SessionError::PanelNotOpen { .. })
        ));
        assert!(matches!(
            state.validate_action("x", "y", "a"),
            Err(SessionError::PanelNotOpen { .. })
        ));
        assert!(matches!(
            state.panel_at_epoch("x", "y", 1),
            Err(SessionError::PanelNotOpen { .. })
        ));
    }

    #[test]
    fn topic_pattern_parse() {
        let p = TopicPattern::parse("addon.*.updated");
        assert_eq!(p.segments.len(), 3);
        assert_eq!(
            p.segments[0],
            TopicPatternSegment::Literal("addon".to_owned())
        );
        assert_eq!(p.segments[1], TopicPatternSegment::Wildcard);
    }

    // =========================================================================
    // SessionRegistry tests
    // =========================================================================

    #[test]
    fn two_sessions_get_different_epochs() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        reg.register(2, "u", false, SessionRegistry::test_org());
        let a = reg.open_panel(1, "notes", "main").unwrap();
        let b = reg.open_panel(2, "notes", "main").unwrap();
        assert_ne!(a, b);
        // Reopening on the same connection takes another fresh epoch.
        let a2 = reg.open_panel(1, "notes", "main").unwrap();
        assert!(a2 != a && a2 != b);
    }

    #[test]
    fn panel_close_on_one_session_leaves_the_other_open() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        reg.register(2, "u", false, SessionRegistry::test_org());
        let a = reg.open_panel(1, "notes", "main").unwrap();
        let b = reg.open_panel(2, "notes", "main").unwrap();

        let read = |id| {
            reg.get(id)
                .unwrap()
                .lock()
                .get_panel("notes", "main")
                .unwrap()
                .reads
                .child_token()
        };
        let first = read(1);
        let other_read = read(2);
        assert!(reg.close_panel(1, "notes", "main", a));
        assert!(first.is_cancelled());
        assert!(!other_read.is_cancelled());
        assert!(reg
            .get(1)
            .unwrap()
            .lock()
            .get_panel("notes", "main")
            .is_none());
        let other = reg.get(2).unwrap();
        assert_eq!(
            other.lock().get_panel("notes", "main").unwrap().panel_epoch,
            b
        );
        assert_eq!(
            reg.connections_with_panel(&["u"], "org-default", "notes", Some("main"))
                .len(),
            1
        );
    }

    #[test]
    fn close_with_an_unknown_epoch_or_connection_is_silent() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, "notes", "main").unwrap();
        assert!(!reg.close_panel(1, "notes", "main", epoch + 1_000_000));
        assert!(!reg.close_panel(99, "notes", "main", epoch));
        assert!(reg
            .get(1)
            .unwrap()
            .lock()
            .get_panel("notes", "main")
            .is_some());
    }

    #[test]
    fn connections_with_panel_filters_user_addon_and_panel() {
        let reg = SessionRegistry::new();
        reg.register(1, "alice", false, SessionRegistry::test_org());
        reg.register(2, "alice", false, SessionRegistry::test_org());
        reg.register(3, "bob", false, SessionRegistry::test_org());
        reg.open_panel(1, "notes", "main").unwrap();
        reg.open_panel(2, "notes", "graph").unwrap();
        reg.open_panel(3, "notes", "main").unwrap();

        let ids = |v: Vec<Arc<UiConnection>>| v.iter().map(|c| c.connection_id).collect::<Vec<_>>();
        assert_eq!(
            ids(reg.connections_with_panel(&["alice"], "org-default", "notes", Some("main"))),
            vec![1]
        );
        assert_eq!(
            ids(reg.connections_with_panel(&["alice"], "org-default", "notes", None)),
            vec![1, 2]
        );
        assert!(reg
            .connections_with_panel(&["alice"], "org-default", "rag", None)
            .is_empty());
        assert_eq!(
            ids(reg.connections_with_panel(
                &["alice", "bob"],
                "org-default",
                "notes",
                Some("main")
            )),
            vec![1, 3]
        );
        assert!(reg
            .connections_with_panel(&[], "org-default", "notes", None)
            .is_empty());
    }

    #[test]
    fn closing_a_panel_releases_its_ephemeral_keys_unless_shared() {
        use super::super::state_store::{AddonStateStore, Tier};
        let addon = "ui-session-ephemeral-test";
        let scope = super::super::state_store::StateScope::new(addon, "org-a");
        let store = AddonStateStore::global();
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        reg.register(2, "u", false, SessionRegistry::test_org());
        let a = reg.open_panel(1, addon, "main").unwrap();
        let b = reg.open_panel(2, addon, "main").unwrap();

        for key in ["sess:u:a", "shared"] {
            store
                .set(&scope, key, b"x".to_vec(), Tier::Ephemeral)
                .unwrap();
            assert!(reg
                .get(1)
                .unwrap()
                .lock()
                .note_ephemeral_key(&scope, "main", a, key));
        }
        assert!(reg
            .get(2)
            .unwrap()
            .lock()
            .note_ephemeral_key(&scope, "main", b, "shared"));
        store
            .set(&scope, "durable", b"d".to_vec(), Tier::Durable)
            .unwrap();
        assert!(reg
            .get(1)
            .unwrap()
            .lock()
            .note_ephemeral_key(&scope, "main", a, "durable"));
        // A stale epoch is not tracked.
        assert!(!reg
            .get(1)
            .unwrap()
            .lock()
            .note_ephemeral_key(&scope, "main", b, "x"));

        assert!(reg.close_panel(1, addon, "main", a));
        assert!(
            store.get(&scope, "sess:u:a").is_none(),
            "per-tab key dropped"
        );
        assert!(
            store.get(&scope, "shared").is_some(),
            "key of a live panel kept"
        );
        assert!(
            store.get(&scope, "durable").is_some(),
            "durable never dropped here"
        );

        reg.remove(2);
        assert!(store.get(&scope, "shared").is_none());
        store.drop_addon(addon);
    }

    // =========================================================================
    // UiOutbox tests
    // =========================================================================

    #[test]
    fn outbox_numbers_envelopes_continuously_in_queue_order() {
        let mut state = SessionState::new();
        for n in 1..=3 {
            assert_eq!(state.enqueue(ready(n)), EnqueueOutcome::Queued);
        }
        let outbox = state.outbox().clone();
        let got: Vec<Envelope<UiPayload>> = std::iter::from_fn(|| outbox.pop_encoded())
            .map(|b| decode(&b))
            .collect();
        assert_eq!(got.len(), 3);
        for (i, env) in got.iter().enumerate() {
            assert_eq!(env.msg_id, i as u64 + 1);
            assert_eq!(env.channel, Channel::Ui);
            assert_eq!(env.correlation_id, Some(i as u64 + 1));
            assert_eq!(env.basis_seq, Some(i as u64 + 1));
        }
    }

    #[test]
    fn outbox_overflow_resets_panels_once_and_keeps_numbering() {
        let outbox = UiOutbox::with_capacity(4);
        let mut state = SessionState::with_outbox(outbox.clone());
        let epoch = allocate_panel_epoch();
        state.open_panel("a", "p", epoch);
        register_plain_shell(&mut state, "a", "p", epoch);

        // One envelope leaves before the backlog builds up.
        assert_eq!(state.enqueue(ready(1)), EnqueueOutcome::Queued);
        assert_eq!(decode(&outbox.pop_encoded().unwrap()).msg_id, 1);

        for n in 2..=5 {
            assert_eq!(state.enqueue(ready(n)), EnqueueOutcome::Queued);
        }
        let EnqueueOutcome::Overflowed(closed) = state.enqueue(ready(6)) else {
            panic!("expected overflow");
        };
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].panel_epoch, epoch);
        assert!(state.get_panel("a", "p").is_none());

        // Only the reset is left, and it continues the numbering.
        assert_eq!(outbox.len(), 1);
        let reset = decode(&outbox.pop_encoded().unwrap());
        assert_eq!(reset.msg_id, 2);
        match reset.payload {
            UiPayload::PanelReset(r) => {
                assert_eq!((r.addon_id.as_str(), r.panel_id.as_str()), ("a", "p"));
                assert!(r.new_panel_epoch > epoch);
            }
            other => panic!("expected PanelReset, got {other:?}"),
        }
        assert!(outbox.pop_encoded().is_none());

        // Later messages keep counting from there.
        assert_eq!(state.enqueue(ready(7)), EnqueueOutcome::Queued);
        assert_eq!(decode(&outbox.pop_encoded().unwrap()).msg_id, 3);
    }

    #[tokio::test]
    async fn outbox_next_encoded_wakes_on_push_and_ends_on_close() {
        let outbox = UiOutbox::new();
        let reader = {
            let outbox = outbox.clone();
            tokio::spawn(async move {
                let mut ids = Vec::new();
                while let Some(bytes) = outbox.next_encoded().await {
                    ids.push(decode(&bytes).msg_id);
                }
                ids
            })
        };
        let mut state = SessionState::with_outbox(outbox.clone());
        tokio::task::yield_now().await;
        state.enqueue(ready(1));
        state.enqueue(ready(2));
        while !outbox.is_empty() {
            tokio::task::yield_now().await;
        }
        outbox.close();
        assert_eq!(reader.await.unwrap(), vec![1, 2]);
    }

    #[test]
    fn background_basis_is_the_last_intent_completed_before_the_call_started() {
        let mut state = SessionState::new();
        assert_eq!(
            state.basis_at(CompletionMark::now()),
            BackgroundBasis::Known(None)
        );
        state.complete_intent(9);
        state.complete_intent(4);
        let started = CompletionMark::now();
        assert_eq!(state.basis_at(started), BackgroundBasis::Known(Some(9)));
        // An action completing while the background call runs is not its basis.
        state.complete_intent(12);
        assert_eq!(state.basis_at(started), BackgroundBasis::Known(Some(9)));
        assert_eq!(
            state.basis_at(CompletionMark::now()),
            BackgroundBasis::Known(Some(12))
        );
    }

    #[test]
    fn a_background_call_older_than_the_history_is_expired() {
        let mut state = SessionState::new();
        state.complete_intent(1);
        let started = CompletionMark::now();
        for intent in 2..(2 + COMPLETION_HISTORY as u64) {
            state.complete_intent(intent);
        }
        // Entry 1 is now the evicted one and still answers exactly.
        assert_eq!(state.basis_at(started), BackgroundBasis::Known(Some(1)));
        state.complete_intent(1_000);
        assert_eq!(state.basis_at(started), BackgroundBasis::Expired);
    }

    #[test]
    fn a_connection_caps_its_open_panels() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        for i in 0..MAX_OPEN_PANELS_PER_CONNECTION {
            reg.open_panel(1, "notes", &format!("p{i}")).unwrap();
        }
        assert_eq!(
            reg.open_panel(1, "notes", "one-too-many"),
            Err(SessionError::TooManyPanels {
                max: MAX_OPEN_PANELS_PER_CONNECTION
            })
        );
        // Reopening a panel it holds replaces it and is still allowed.
        reg.open_panel(1, "notes", "p0").unwrap();
        // Another connection has its own budget.
        reg.register(2, "u", false, SessionRegistry::test_org());
        reg.open_panel(2, "notes", "one-too-many").unwrap();
    }

    fn ack_item(intent: u64) -> OutboxItem {
        use tentaflow_sdk_spec::protocol::ids::ClientActionId;
        use tentaflow_sdk_spec::protocol::ui::action::{ActionAck, ActionStatus};
        OutboxItem {
            payload: UiPayload::ActionAck(ActionAck {
                addon_id: "a".into(),
                panel_id: "p".into(),
                panel_epoch: 1,
                action_id: "save".into(),
                client_action_id: ClientActionId::from_bytes([intent as u8; 16]),
                status: ActionStatus::Ok,
            }),
            correlation_id: Some(intent),
            basis_seq: Some(intent),
        }
    }

    #[test]
    fn overflow_without_open_panels_keeps_the_acks_the_page_waits_for() {
        let outbox = UiOutbox::with_capacity(3);
        let mut state = SessionState::with_outbox(outbox.clone());
        assert_eq!(state.enqueue(ready(1)), EnqueueOutcome::Queued);
        assert_eq!(state.enqueue(ack_item(2)), EnqueueOutcome::Queued);
        assert_eq!(state.enqueue(ready(3)), EnqueueOutcome::Queued);
        assert_eq!(state.enqueue(ack_item(4)), EnqueueOutcome::Queued);
        // Acks do not take the capacity of regular messages: a third regular
        // one still fits, the fourth overflows and both acks are kept.
        assert_eq!(state.enqueue(ready(5)), EnqueueOutcome::Queued);
        assert_eq!(state.enqueue(ready(6)), EnqueueOutcome::Overflowed(vec![]));
        let got: Vec<Envelope<UiPayload>> = std::iter::from_fn(|| outbox.pop_encoded())
            .map(|b| decode(&b))
            .collect();
        assert_eq!(
            got.iter().map(|e| e.correlation_id).collect::<Vec<_>>(),
            vec![Some(2), Some(4)]
        );
        assert!(got
            .iter()
            .all(|e| matches!(e.payload, UiPayload::ActionAck(_))));
        assert_eq!(
            got.iter().map(|e| e.msg_id).collect::<Vec<_>>(),
            vec![1, 2],
            "numbering stays continuous"
        );
    }

    /// Host answers may use the reserve the regular budget leaves; one that
    /// does not fit the whole budget closes the connection (4008) instead
    /// of being dropped or growing the queue.
    #[test]
    fn host_answers_past_the_whole_budget_close_the_connection() {
        use tentaflow_sdk_spec::protocol::ui::action::ActionStatus;
        let outbox = UiOutbox::new();
        let mut state = SessionState::with_outbox(outbox.clone());
        let big_ack = |intent: u64| {
            let mut item = ack_item(intent);
            if let UiPayload::ActionAck(ack) = &mut item.payload {
                ack.status = ActionStatus::Error {
                    error_code: 1,
                    message: "x".repeat(256 * 1024),
                };
            }
            item
        };
        let (mut intent, mut queued_bytes) = (0, 0);
        let outcome = loop {
            intent += 1;
            match state.enqueue(big_ack(intent)) {
                EnqueueOutcome::Queued => queued_bytes = outbox.bytes(),
                other => break other,
            }
        };
        assert_eq!(outcome, EnqueueOutcome::Closed);
        assert!(queued_bytes > UI_OUTBOX_MAX_BYTES - UI_HOST_RESERVE_BYTES);
        assert!(queued_bytes <= UI_OUTBOX_MAX_BYTES);
        assert_eq!(outbox.close_code(), Some(UI_OUTBOX_CLOSE));
        assert!(
            outbox.pop_encoded().is_none(),
            "the closed outbox sends nothing"
        );
    }

    fn reset_item(panel: &str, epoch: u64) -> OutboxItem {
        OutboxItem {
            payload: UiPayload::PanelReset(PanelReset {
                addon_id: "a".into(),
                panel_id: panel.into(),
                new_panel_epoch: epoch,
                reason: "ui_queue_overflow".into(),
            }),
            correlation_id: None,
            basis_seq: None,
        }
    }

    fn reply_item(intent: u64, result_bytes: usize) -> OutboxItem {
        use tentaflow_sdk_spec::protocol::ui::action::{ActionStatus, ServerReply};
        OutboxItem {
            payload: UiPayload::ServerReply(ServerReply {
                addon_id: "a".into(),
                panel_id: "p".into(),
                panel_epoch: 1,
                name: "load".into(),
                status: ActionStatus::Ok,
                result: Some(vec![7; result_bytes]),
            }),
            correlation_id: Some(intent),
            basis_seq: Some(intent),
        }
    }

    #[test]
    fn an_older_reset_never_replaces_a_newer_one_of_its_panel() {
        let outbox = UiOutbox::new();
        assert_eq!(outbox.push(reset_item("p", 10)), OutboxPush::Queued);
        assert_eq!(outbox.push(reset_item("p", 5)), OutboxPush::Queued);
        let got: Vec<u64> = std::iter::from_fn(|| outbox.pop_encoded())
            .filter_map(|b| match decode(&b).payload {
                UiPayload::PanelReset(r) => Some(r.new_panel_epoch),
                _ => None,
            })
            .collect();
        assert_eq!(got, vec![10]);
    }

    /// §2.10: the 65th panel answer kept beside the content closes the
    /// connection with 4010 - after real overflows of the 1024-message
    /// queue, and on a plain push as well.
    #[test]
    fn the_65th_retained_panel_answer_closes_the_connection() {
        let outbox = UiOutbox::new();
        let mut state = SessionState::with_outbox(outbox.clone());
        let mut overflows = 0;
        let mut intent = 0;
        'panels: for i in 0..70 {
            state.open_panel("a", &format!("p{i}"), 1);
            loop {
                intent += 1;
                match state.enqueue(ready(intent)) {
                    EnqueueOutcome::Queued => {}
                    EnqueueOutcome::Overflowed(_) => break,
                    EnqueueOutcome::Closed => break 'panels,
                }
            }
            overflows += 1;
            if outbox.close_code().is_some() {
                break;
            }
        }
        assert_eq!(overflows, UI_RETAINED_MAX + 1);
        assert_eq!(outbox.close_code(), Some(UI_RETAINED_CLOSE));
        assert!(
            outbox.pop_encoded().is_none(),
            "the resync replaces delivery"
        );

        let outbox = UiOutbox::new();
        let mut state = SessionState::with_outbox(outbox.clone());
        for i in 0..UI_RETAINED_MAX as u64 {
            let error = OutboxItem {
                payload: UiPayload::PanelError(PanelError {
                    addon_id: "a".into(),
                    panel_id: format!("p{i}"),
                    code: tentaflow_sdk_spec::ErrorCode::AddonUnloaded,
                    message: String::new(),
                }),
                correlation_id: Some(i + 1),
                basis_seq: None,
            };
            let last = i + 1 == UI_RETAINED_MAX as u64;
            let mut over = error.clone();
            if let UiPayload::PanelError(e) = &mut over.payload {
                e.panel_id = "one-more".into();
            }
            assert_eq!(state.enqueue(error), EnqueueOutcome::Queued);
            if last {
                assert_eq!(state.enqueue(over), EnqueueOutcome::Closed);
            }
        }
        assert_eq!(outbox.close_code(), Some(UI_RETAINED_CLOSE));
    }

    /// K13: 100 contents of 512 KiB, each followed by a server reply whose
    /// result alternates between 512 KiB (too large) and a valid 60 KiB,
    /// never take the queue past 8 MiB of encoded envelopes;
    /// the panel reset survives the overflow, a result past 64 KiB never
    /// enters the queue, and the counted bytes are the envelopes that leave.
    #[test]
    fn a_load_of_large_answers_stays_within_the_byte_budget() {
        use tentaflow_sdk_spec::protocol::ui::action::{ActionStatus, SERVER_REPLY_MAX_RESULT_BYTES};
        use tentaflow_sdk_spec::protocol::value::Value;
        let outbox = UiOutbox::new();
        let mut state = SessionState::with_outbox(outbox.clone());
        state.open_panel("a", "p", 1);
        for i in 0..100u64 {
            let mut content = OutboxItem {
                payload: UiPayload::CollectionDelta(delta(0, i + 1, false, &[], &[])),
                correlation_id: None,
                basis_seq: None,
            };
            if let UiPayload::CollectionDelta(d) = &mut content.payload {
                d.upserts = vec![Value::Text("x".repeat(512 * 1024))];
            }
            assert_ne!(state.enqueue(content), EnqueueOutcome::Closed);
            assert!(outbox.bytes() <= UI_OUTBOX_MAX_BYTES);
            // Every other answer carries a valid result an overflow must drop.
            let result = if i % 2 == 0 { 512 * 1024 } else { 60 * 1024 };
            assert_ne!(
                state.enqueue(reply_item(i + 1, result)),
                EnqueueOutcome::Closed
            );
            assert!(outbox.bytes() <= UI_OUTBOX_MAX_BYTES);
        }
        assert_eq!(
            state.enqueue(reply_item(1_000, SERVER_REPLY_MAX_RESULT_BYTES)),
            EnqueueOutcome::Queued
        );
        let (counted, len) = (outbox.bytes(), outbox.len());
        let frames: Vec<Vec<u8>> = std::iter::from_fn(|| outbox.pop_encoded()).collect();
        let sent: usize = frames.iter().map(Vec::len).sum();
        // Only the msg_id width differs: the budget assumes the widest one.
        assert!(
            counted >= sent && counted - sent <= 8 * len,
            "{counted} vs {sent}"
        );
        let got: Vec<UiPayload> = frames.iter().map(|b| decode(b).payload).collect();
        assert!(got.iter().any(|p| matches!(p, UiPayload::PanelReset(_))));
        for payload in &got {
            if let UiPayload::ServerReply(r) = payload {
                match r.result.as_ref() {
                    Some(result) => assert!(result.len() <= SERVER_REPLY_MAX_RESULT_BYTES),
                    None => assert!(matches!(
                        r.status,
                        ActionStatus::Error { error_code, .. }
                            if error_code == tentaflow_sdk_spec::ErrorCode::MessageTooLarge.as_u16()
                                || error_code == tentaflow_sdk_spec::ErrorCode::QueueOverflowed.as_u16()
                    )),
                }
            }
        }
        // Every call gets exactly one answer, and each error names its own
        // cause: results past 64 KiB (odd intents) are too large, a valid
        // 60 KiB one (even intents) is only ever dropped by an overflow.
        let replies: Vec<(u64, &ActionStatus)> = frames
            .iter()
            .map(|b| decode(b))
            .zip(got.iter())
            .filter_map(|(env, p)| match p {
                UiPayload::ServerReply(r) => Some((env.correlation_id.expect("answer"), &r.status)),
                _ => None,
            })
            .collect();
        let mut intents: Vec<u64> = replies.iter().map(|(intent, _)| *intent).collect();
        intents.sort_unstable();
        let expected: Vec<u64> = (1..=100).chain([1_000]).collect();
        assert_eq!(intents, expected, "one answer per call");
        let code = |status: &ActionStatus| match status {
            ActionStatus::Error { error_code, .. } => Some(*error_code),
            _ => None,
        };
        let too_large = tentaflow_sdk_spec::ErrorCode::MessageTooLarge.as_u16();
        let overflowed = tentaflow_sdk_spec::ErrorCode::QueueOverflowed.as_u16();
        assert!(replies.iter().any(|(_, s)| code(s) == Some(too_large)));
        assert!(replies.iter().any(|(_, s)| code(s) == Some(overflowed)));
        for (intent, status) in &replies {
            if *intent <= 100 && intent % 2 == 1 {
                assert_eq!(code(status), Some(too_large), "intent {intent}");
            } else if code(status) == Some(too_large) {
                panic!("a valid result of intent {intent} was called too large");
            }
        }
    }

    /// Regression (round 3, K13): a server reply whose result alone did not
    /// fit the regular budget left was cut to `QueueOverflowed` while its
    /// panels stayed open, so the page lost a valid result and never
    /// resynced. It is an overflow: the panels reset, the answer goes
    /// without its result.
    #[test]
    fn a_result_past_the_regular_room_left_overflows_the_panels() {
        use tentaflow_sdk_spec::protocol::ui::action::ActionStatus;
        use tentaflow_sdk_spec::protocol::value::Value;
        let outbox = UiOutbox::new();
        let mut state = SessionState::with_outbox(outbox.clone());
        state.open_panel("a", "p", 1);
        let room = UI_OUTBOX_MAX_BYTES - UI_HOST_RESERVE_BYTES;
        let mut seq = 0;
        while outbox.bytes() + (17 + 40) * 1024 <= room {
            seq += 1;
            let mut content = OutboxItem {
                payload: UiPayload::CollectionDelta(delta(0, seq, false, &[], &[])),
                correlation_id: None,
                basis_seq: None,
            };
            if let UiPayload::CollectionDelta(d) = &mut content.payload {
                d.upserts = vec![Value::Text("x".repeat(16 * 1024))];
            }
            assert_eq!(state.enqueue(content), EnqueueOutcome::Queued);
        }
        // Content still fits; the 60 KiB result does not.
        assert!(room - outbox.bytes() > 32 * 1024);
        let outcome = state.enqueue(reply_item(7, 60 * 1024));
        assert!(
            matches!(&outcome, EnqueueOutcome::Overflowed(closed) if closed.len() == 1),
            "{outcome:?}"
        );
        let got: Vec<Envelope<UiPayload>> = std::iter::from_fn(|| outbox.pop_encoded())
            .map(|b| decode(&b))
            .collect();
        assert!(got.iter().any(|e| matches!(
            &e.payload,
            UiPayload::PanelReset(r) if r.panel_id == "p"
        )));
        let reply = got
            .iter()
            .find(|e| e.correlation_id == Some(7))
            .expect("the call is answered");
        assert!(matches!(
            &reply.payload,
            UiPayload::ServerReply(r) if r.result.is_none() && matches!(
                r.status,
                ActionStatus::Error { error_code, .. }
                    if error_code == tentaflow_sdk_spec::ErrorCode::QueueOverflowed.as_u16()
            )
        ));
    }

    // =========================================================================
    // TopicPattern matching tests
    // =========================================================================

    #[test]
    fn topic_pattern_matches_exact_literals() {
        let p = TopicPattern::parse("addon.contacts.updated");
        let segments = vec![
            ("literal".into(), "addon".into()),
            ("literal".into(), "contacts".into()),
            ("literal".into(), "updated".into()),
        ];
        assert!(p.matches_topic_segments(&segments));
    }

    #[test]
    fn topic_pattern_wildcard_matches_any_value() {
        let p = TopicPattern::parse("addon.*.updated");
        let segments = vec![
            ("literal".into(), "addon".into()),
            ("id".into(), "anything-here".into()),
            ("literal".into(), "updated".into()),
        ];
        assert!(p.matches_topic_segments(&segments));
    }

    #[test]
    fn topic_pattern_length_mismatch_rejects() {
        let p = TopicPattern::parse("addon.contacts");
        let segments = vec![
            ("literal".into(), "addon".into()),
            ("literal".into(), "contacts".into()),
            ("literal".into(), "extra".into()),
        ];
        assert!(!p.matches_topic_segments(&segments));
    }

    #[test]
    fn topic_pattern_literal_mismatch_rejects() {
        let p = TopicPattern::parse("addon.contacts.deleted");
        let segments = vec![
            ("literal".into(), "addon".into()),
            ("literal".into(), "contacts".into()),
            ("literal".into(), "updated".into()),
        ];
        assert!(!p.matches_topic_segments(&segments));
    }

    // =========================================================================
    // validate_event_publish tests
    // =========================================================================

    #[test]
    fn validate_event_publish_allowed() {
        let mut state = SessionState::new();
        let epoch = 1;
        state.open_panel("addon-a", "main", epoch);

        state
            .register_shell(
                "addon-a",
                "main",
                epoch,
                HashSet::new(),
                HashMap::new(),
                vec![TopicPattern::parse("addon-a.*.updated")],
                Vec::new(),
            )
            .unwrap();

        let segments = vec![
            ("literal".into(), "addon-a".into()),
            ("id".into(), "entity-123".into()),
            ("literal".into(), "updated".into()),
        ];
        assert!(state.validate_event_publish("addon-a", &segments).is_ok());
    }

    #[test]
    fn validate_event_publish_denied() {
        let mut state = SessionState::new();
        let epoch = 1;
        state.open_panel("addon-a", "main", epoch);

        state
            .register_shell(
                "addon-a",
                "main",
                epoch,
                HashSet::new(),
                HashMap::new(),
                vec![TopicPattern::parse("addon-a.contacts.updated")],
                Vec::new(),
            )
            .unwrap();

        let segments = vec![
            ("literal".into(), "addon-a".into()),
            ("literal".into(), "contacts".into()),
            ("literal".into(), "deleted".into()),
        ];
        let err = state
            .validate_event_publish("addon-a", &segments)
            .unwrap_err();
        assert!(matches!(err, SessionError::EventTopicNotDeclared { .. }));
    }

    #[test]
    fn validate_event_publish_no_panels_open() {
        let state = SessionState::new();
        let segments = vec![("literal".into(), "x".into())];
        let err = state
            .validate_event_publish("addon-a", &segments)
            .unwrap_err();
        assert!(matches!(err, SessionError::EventTopicNotDeclared { .. }));
    }

    /// Regression (verification review, 5): a visibility lookup that failed
    /// read as "does not see", so a pool timeout during a visibility change
    /// ended the panels of every non-admin session. An outage keeps them.
    #[test]
    fn a_failed_visibility_lookup_keeps_the_panel() {
        let db: crate::db::DbPool = Arc::new(crate::db::Db::with_unavailable_reads(
            rusqlite::Connection::open_in_memory().unwrap(),
        ));
        let registry = SessionRegistry::new();
        let outbox = registry.register(1, "member", false, SessionRegistry::test_org());
        registry.open_panel(1, "addon-a", "main").unwrap();
        while outbox.pop_encoded().is_some() {}
        registry.unload_hidden_panels(&db, None);
        assert!(outbox.pop_encoded().is_none(), "the outage ended the panel");
        assert!(registry
            .get(1)
            .unwrap()
            .lock()
            .has_open_panel_for_addon("addon-a"));
    }

    /// Regression (final review, 5): a lookup that answered "hidden" before
    /// access came back ended the panel the user opened after it, under its
    /// new epoch, with a terminal `AddonUnloaded`.
    #[test]
    fn a_panel_reopened_after_the_visibility_lookup_stays_open() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, package_id, package_version, \
             manifest_json, is_enabled, admin_only) \
             VALUES ('addon-a', 'a', '1.0.0', 'addon-a', '1.0.0', '', 1, 1)",
            [],
        )
        .unwrap();
        let db: crate::db::DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let registry = Arc::new(SessionRegistry::new());
        let outbox = registry.register(1, "member", false, SessionRegistry::test_org());
        registry.open_panel(1, "addon-a", "main").unwrap();
        while outbox.pop_encoded().is_some() {}
        let reopen = registry.clone();
        visibility_hooks::set_after_lookup(move || {
            reopen.open_panel(1, "addon-a", "main").unwrap();
        });
        registry.unload_hidden_panels(&db, None);
        assert!(registry
            .get(1)
            .unwrap()
            .lock()
            .has_open_panel_for_addon("addon-a"));
        let unloaded = std::iter::from_fn(|| outbox.pop_encoded()).any(|bytes| {
            matches!(
                minicbor::decode::<tentaflow_sdk_spec::Envelope<UiPayload>>(&bytes)
                    .unwrap()
                    .payload,
                UiPayload::PanelError(e)
                    if e.code == tentaflow_sdk_spec::ErrorCode::AddonUnloaded
            )
        });
        assert!(!unloaded, "the reopened panel heard AddonUnloaded");
    }
}
