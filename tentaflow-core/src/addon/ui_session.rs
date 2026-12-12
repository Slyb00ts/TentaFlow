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
//   let outbox = registry.register(connection_id, "user-uuid", false);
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
    CollectionDecl, CollectionDelta, DeltaContinuity, DeltaCursor,
};
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::protocol::ui::panel::PanelReset;
use tentaflow_sdk_spec::{
    Channel, Envelope, Flags, Priority, ProtocolVersion, SessionId, UiPayload,
};
use thiserror::Error;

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
    /// Items the connection holds, known from the first reset on; `None`
    /// while the base the browser kept from earlier is unknown to Core.
    /// Shared so a batch checkpoint costs no copy of the set.
    items: Option<Arc<HashSet<u64>>>,
    /// A delta was refused for exceeding `max_items`: the browser lacks it,
    /// so nothing more is delivered until the panel reopens.
    poisoned: bool,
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
}

impl CollectionTrack {
    fn new(decl: &CollectionDecl) -> Self {
        Self {
            max_items: decl.max_items,
            derived: decl.is_derived(),
            cursor: None,
            items: None,
            poisoned: false,
        }
    }

    fn apply(&mut self, delta: &CollectionDelta) -> Result<CollectionStep, CollectionRefusal> {
        if self.derived {
            return Err(CollectionRefusal::Derived);
        }
        if self.poisoned {
            return Err(CollectionRefusal::Poisoned);
        }
        // Without a cursor the delta continues the one the browser reported
        // in `PanelOpen`, which the browser checks itself.
        if let Some(cursor) = self.cursor {
            match delta.continuity(cursor) {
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
        self.cursor = Some(delta.cursor_after(self.cursor));
        Ok(CollectionStep::Deliver)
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

/// Shared between a lane job and the addon call it runs. `superseded` is set
/// when a newer call of the same action replaced this one on a `latest` /
/// `stream` lane, or when its connection went away; host functions then refuse
/// the call's UI messages and ephemeral writes so the addon stops early.
#[derive(Debug, Default)]
pub struct LaneTicket {
    superseded: AtomicBool,
}

impl LaneTicket {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn supersede(&self) {
        self.superseded.store(true, Ordering::Release);
    }

    pub fn is_superseded(&self) -> bool {
        self.superseded.load(Ordering::Acquire)
    }
}

/// Provenance of a UI-driven addon call. Set by the host only - the addon can
/// neither see nor forge it - and carried in `AddonCallProvenance::ui`.
#[derive(Debug, Clone)]
pub struct UiCallStamp {
    pub connection_id: u64,
    pub panel_id: String,
    pub panel_epoch: u64,
    /// Transport correlation id of the request that caused the call (the
    /// browser's intent number).
    pub intent: u64,
    pub kind: UiCallKind,
    pub lane: ActionLane,
    /// Action the call runs (`None` for a panel open): a newer `stream` call
    /// of the same action ends the streams this one bound.
    pub action_id: Option<String>,
    pub ticket: Arc<LaneTicket>,
}

impl PartialEq for UiCallStamp {
    fn eq(&self, other: &Self) -> bool {
        self.connection_id == other.connection_id
            && self.panel_id == other.panel_id
            && self.action_id == other.action_id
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
    /// An answer the host owes the page (an action's ack, a failed open). The
    /// page waits for it, so an overflow reset keeps it instead of dropping it
    /// with the backlog.
    fn is_host_answer(&self) -> bool {
        matches!(
            self.payload,
            UiPayload::ActionAck(_) | UiPayload::PanelError(_)
        )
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

struct OutboxInner {
    queue: VecDeque<OutboxItem>,
    /// `msg_id` of the next envelope handed to the socket. Assigned when the
    /// envelope leaves, not when it is queued, so frames dropped by an
    /// overflow never leave a gap the browser would read as loss.
    next_msg_id: u64,
    closed: bool,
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
                next_msg_id: 1,
                closed: false,
            }),
            notify: tokio::sync::Notify::new(),
            session_id: SessionId::from_bytes(*uuid::Uuid::new_v4().as_bytes()),
            capacity,
        })
    }

    fn push(&self, item: OutboxItem) -> OutboxPush {
        {
            let mut inner = self.inner.lock();
            if inner.closed {
                return OutboxPush::Closed;
            }
            if inner.queue.len() >= self.capacity {
                return OutboxPush::Full(Box::new(item));
            }
            inner.queue.push_back(item);
        }
        self.notify.notify_one();
        OutboxPush::Queued
    }

    /// Drops the backlog after an overflow, ignoring the capacity for what it
    /// queues instead: host answers already waiting and `offered` (when it is
    /// one) stay in order, since the page waits for each of them, followed by
    /// `resets`, the reserved slot that tells the browser to rebuild what it
    /// lost.
    fn reset_pending(&self, offered: OutboxItem, resets: Vec<OutboxItem>) {
        {
            let mut inner = self.inner.lock();
            if inner.closed {
                return;
            }
            inner.queue.retain(OutboxItem::is_host_answer);
            if offered.is_host_answer() {
                inner.queue.push_back(offered);
            }
            inner.queue.extend(resets);
        }
        self.notify.notify_one();
    }

    pub fn len(&self) -> usize {
        self.inner.lock().queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Stops the outbox: pending messages are dropped and the drain task ends.
    pub fn close(&self) {
        {
            let mut inner = self.inner.lock();
            inner.closed = true;
            inner.queue.clear();
        }
        self.notify.notify_one();
    }

    /// Takes the next message and encodes it as an envelope with the next
    /// `msg_id`. `None` when nothing is waiting.
    pub fn pop_encoded(&self) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock();
        while let Some(item) = inner.queue.pop_front() {
            let envelope = Envelope {
                protocol_version: ProtocolVersion::V1,
                channel: Channel::Ui,
                msg_id: inner.next_msg_id,
                correlation_id: item.correlation_id,
                ts_ms: chrono::Utc::now().timestamp_millis(),
                session_id: self.session_id,
                trace_id: None,
                deadline_ms: None,
                priority: Priority::Interactive,
                flags: Flags::RELIABLE,
                payload: item.payload,
                basis_seq: item.basis_seq,
            };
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
    /// Set to `true` after `register_shell` succeeds. Prevents double
    /// registration for the same panel open cycle.
    shell_registered: bool,
}

impl PanelOwnership {
    fn new(panel_epoch: u64) -> Self {
        Self {
            panel_epoch,
            state_revision: 0,
            declared_slots: HashSet::new(),
            declared_actions: HashMap::new(),
            declared_event_publish: Vec::new(),
            declared_event_subscribe: Vec::new(),
            declared_templates: HashSet::new(),
            collections: HashMap::new(),
            locale: None,
            shell_registered: false,
        }
    }

    pub fn declares_collection(&self, collection_id: &str) -> bool {
        self.collections.contains_key(collection_id)
    }
}

/// A panel that left a session, with the ephemeral state keys its calls wrote
/// (see `SessionRegistry::release_closed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedPanel {
    pub addon_id: String,
    pub panel_id: String,
    pub panel_epoch: u64,
    pub ephemeral_keys: HashSet<String>,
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
    ephemeral_keys: HashSet<String>,
}

impl OpenPanel {
    fn into_closed(self) -> ClosedPanel {
        ClosedPanel {
            addon_id: self.addon_id,
            panel_id: self.panel_id,
            panel_epoch: self.ownership.panel_epoch,
            ephemeral_keys: self.ephemeral_keys,
        }
    }
}

/// Saved panel declarations of one session (`SessionState::checkpoint`).
#[derive(Debug)]
pub struct PanelCheckpoint(Vec<(String, String, PanelOwnership)>);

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

    pub fn with_outbox(outbox: Arc<UiOutbox>) -> Self {
        Self {
            open_panels: Vec::with_capacity(4),
            ui_credits: UiCredits::new(INITIAL_UI_CREDITS),
            last_completed_intent: 0,
            completions: VecDeque::new(),
            evicted: None,
            outbox,
        }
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
        replaced
    }

    /// Removes a panel, returning it for cleanup.
    pub fn close_panel(&mut self, addon_id: &str, panel_id: &str) -> Option<ClosedPanel> {
        let idx = self.find_panel(addon_id, panel_id)?;
        Some(self.open_panels.swap_remove(idx).into_closed())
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
        Some(self.open_panels.swap_remove(idx).into_closed())
    }

    fn close_all_panels(&mut self) -> Vec<ClosedPanel> {
        self.open_panels
            .drain(..)
            .map(OpenPanel::into_closed)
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

        Ok(())
    }

    /// Records the templates and collections of the shell just registered.
    /// Collections start with nothing delivered on this connection.
    pub fn register_shell_catalog(
        &mut self,
        addon_id: &str,
        panel_id: &str,
        templates: HashSet<String>,
        collections: &[CollectionDecl],
    ) -> Result<(), SessionError> {
        let ownership =
            self.get_panel_mut(addon_id, panel_id)
                .ok_or_else(|| SessionError::PanelNotOpen {
                    addon_id: addon_id.to_owned(),
                    panel_id: panel_id.to_owned(),
                })?;
        ownership.declared_templates = templates;
        ownership.collections = collections
            .iter()
            .map(|c| (c.id.clone(), CollectionTrack::new(c)))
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
    ) -> Result<CollectionStep, CollectionRefusal> {
        self.get_panel_mut(addon_id, panel_id)
            .and_then(|o| o.collections.get_mut(&delta.collection_id))
            .ok_or(CollectionRefusal::NotDeclared)?
            .apply(delta)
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
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
        key: &str,
    ) -> bool {
        let Some(idx) = self.find_panel(addon_id, panel_id) else {
            return false;
        };
        let panel = &mut self.open_panels[idx];
        if panel.ownership.panel_epoch != panel_epoch {
            return false;
        }
        if panel.ephemeral_keys.contains(key) {
            return true;
        }
        if panel.ephemeral_keys.len() >= MAX_TRACKED_EPHEMERAL_KEYS {
            return false;
        }
        panel.ephemeral_keys.insert(key.to_owned());
        true
    }

    fn tracks_ephemeral_key(&self, addon_id: &str, key: &str) -> bool {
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
        )
    }

    pub fn restore(&mut self, checkpoint: PanelCheckpoint) {
        for (addon_id, panel_id, ownership) in checkpoint.0 {
            if let Some(idx) = self.find_panel(&addon_id, &panel_id) {
                self.open_panels[idx].ownership = ownership;
            }
        }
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
    pub connection_id: u64,
    pub user_id: String,
    /// The session's role is `admin`. Like the launcher and `PanelOpen`, an
    /// admin sees addons hidden from their groups, so background messages
    /// reach an admin's open panel too.
    pub is_admin: bool,
    state: Mutex<SessionState>,
}

impl UiConnection {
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
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates the UI session of a new connection and returns its outbox,
    /// which the connection drains onto its socket.
    pub fn register(&self, connection_id: u64, user_id: &str, is_admin: bool) -> Arc<UiOutbox> {
        let outbox = UiOutbox::new();
        let connection = Arc::new(UiConnection {
            connection_id,
            user_id: user_id.to_owned(),
            is_admin,
            state: Mutex::new(SessionState::with_outbox(outbox.clone())),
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

    /// Records the locale of the `PanelOpen` that opened the panel under
    /// `panel_epoch`, so its shell gets the addon's texts in that language.
    /// A panel reopened meanwhile keeps its own. A tag that is not a BCP 47
    /// shaped locale of at most [`MAX_PANEL_LOCALE_BYTES`] is recorded as
    /// none: the page controls it, and it is kept for the panel's lifetime.
    pub fn set_panel_locale(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
        panel_epoch: u64,
        locale: &str,
    ) {
        let Some(connection) = self.get(connection_id) else {
            return;
        };
        let mut state = connection.lock();
        if let Some(ownership) = state
            .get_panel_mut(addon_id, panel_id)
            .filter(|o| o.panel_epoch == panel_epoch)
        {
            ownership.locale = is_panel_locale(locale).then(|| locale.to_owned());
        }
    }

    /// Connections of any of `users` that have the addon's panel open (any
    /// panel of the addon when `panel_id` is `None`), in connection order.
    pub fn connections_with_panel(
        &self,
        users: &[&str],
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
        let mut found: Vec<Arc<UiConnection>> = candidates
            .into_iter()
            .filter(|c| {
                let state = c.lock();
                match panel_id {
                    Some(panel_id) => state.get_panel(addon_id, panel_id).is_some(),
                    None => state.has_open_panel_for_addon(addon_id),
                }
            })
            .collect();
        found.sort_by_key(|c| c.connection_id);
        found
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
                    store.delete_ephemeral(&panel.addon_id, &key);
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
        addon_id: &str,
        user_id: &str,
        panel_id: &str,
        action_id: &str,
    ) -> Arc<CompletionClaim> {
        let key = CompletionKey {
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
    pub fn is_live(&self, addon_id: &str, user_id: &str, panel_id: &str, action_id: &str) -> bool {
        let key = CompletionKey {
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

    fn delta(base: u64, seq: u64, reset: bool, ids: &[&str], removes: &[&str]) -> CollectionDelta {
        use tentaflow_sdk_spec::protocol::value::Value;
        CollectionDelta {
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

    fn panel_with_rows(max_items: u32) -> SessionState {
        let mut state = SessionState::new();
        state.open_panel("a", "p", 1);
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
            )
            .unwrap();
        state
    }

    #[test]
    fn collection_deltas_must_continue_what_the_connection_holds() {
        let mut state = panel_with_rows(100);
        // The first delta continues the browser's own cursor.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(7, 8, false, &["x"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["y"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["y"], &[])),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(10, 11, false, &["z"], &[])),
            Err(CollectionRefusal::Gap)
        );
        // A reset starts over from any cursor.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 20, true, &["z"], &[])),
            Ok(CollectionStep::Deliver)
        );
        let mut other = delta(20, 21, false, &[], &[]);
        other.collection_id = "other".into();
        assert_eq!(
            state.apply_collection_delta("a", "p", &other),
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
            state.apply_collection_delta("a", "p", &delta(0, 5, true, &["a", "b"], &[])),
            Ok(CollectionStep::Deliver)
        );
        // The action wrote seq 6 and 7 and sends everything after 4.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(4, 7, false, &["b", "c"], &[])),
            Ok(CollectionStep::Deliver)
        );
        // The tick read from its own mark 5 up to 8.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(5, 8, false, &["c", "d"], &["a"])),
            Ok(CollectionStep::Deliver)
        );
        // A delta built before both arrives last: the connection holds it.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(5, 6, false, &["a"], &[])),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(3, 8, false, &["a"], &[])),
            Ok(CollectionStep::AlreadyHeld)
        );
        // Changes 9..=10 never reached this connection.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(10, 11, false, &["e"], &[])),
            Err(CollectionRefusal::Gap)
        );
        // The refused gap left the cursor where it was.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(8, 9, false, &["e"], &[])),
            Ok(CollectionStep::Deliver)
        );
    }

    /// A reset in chunks 349..=352 with a tick's window (320, 352] arriving
    /// between chunks 350 and 351. Delivering the window would move the
    /// cursor to 352 and skip chunks 351/352 as held, losing their items for
    /// good; it is a gap instead, and the reset's own chunks still continue.
    #[test]
    fn a_chunked_reset_is_not_continued_by_another_senders_window() {
        let mut state = panel_with_rows(100);
        let chunk = |base, seq, reset, last, ids: &[&str]| CollectionDelta {
            final_chunk: last,
            ..delta(base, seq, reset, ids, &[])
        };
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 300, true, &["old"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(348, 349, true, false, &["a"])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(349, 350, false, false, &["b"])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(320, 352, false, true, &["b"])),
            Err(CollectionRefusal::Gap)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(350, 351, false, false, &["c"])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(351, 352, false, true, &["d"])),
            Ok(CollectionStep::Deliver)
        );
        // The reset is complete: the same window is now simply held, and a
        // late, older reset from another sender changes nothing.
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(320, 352, false, true, &["b"])),
            Ok(CollectionStep::AlreadyHeld)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(339, 340, true, true, &["x"])),
            Ok(CollectionStep::AlreadyHeld)
        );
        // Windows reaching back to the cursor apply again.
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(330, 353, false, true, &["e"])),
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
            state.apply_collection_delta("a", "p", &chunk(9, 10, true, false)),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(5, 12, false, true)),
            Err(CollectionRefusal::Gap)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &chunk(10, 11, false, true)),
            Ok(CollectionStep::Deliver)
        );
    }

    /// A catch-up after a reload continues the cursor the browser reported;
    /// the next windows overlap it like any other sender's.
    #[test]
    fn a_catch_up_delta_continues_the_browser_cursor() {
        let mut state = panel_with_rows(100);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(42, 45, false, &["x", "y"], &["z"])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(43, 46, false, &["y"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(44, 45, false, &["x"], &[])),
            Ok(CollectionStep::AlreadyHeld)
        );
    }

    /// An item repeated by overlapping windows is one item for `max_items`.
    #[test]
    fn overlapping_windows_count_a_repeated_item_once() {
        let mut state = panel_with_rows(3);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 2, true, &["a", "b"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(1, 3, false, &["b", "c"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(2, 4, false, &["c", "a"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(3, 5, false, &["c", "d"], &[])),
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
                state.apply_collection_delta("a", "p", &d),
                Err(CollectionRefusal::Derived)
            );
        }
        let mut source = delta(0, 1, true, &["n"], &[]);
        source.collection_id = "notes".into();
        assert_eq!(
            state.apply_collection_delta("a", "p", &source),
            Ok(CollectionStep::Deliver)
        );
    }

    #[test]
    fn collection_max_items_counts_what_the_connection_holds() {
        let mut state = panel_with_rows(3);
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 1, true, &["a", "b"], &[])),
            Ok(CollectionStep::Deliver)
        );
        // Replacing an item and removing one keeps the count within bounds.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(1, 2, false, &["a", "c"], &["b"])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(2, 3, false, &["d"], &[])),
            Ok(CollectionStep::Deliver)
        );
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(3, 4, false, &["e"], &[])),
            Err(CollectionRefusal::TooManyItems)
        );
        // The browser lacks that delta: nothing more until it reopens.
        assert_eq!(
            state.apply_collection_delta("a", "p", &delta(0, 5, true, &["a"], &[])),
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
        reg.register(1, "u", false);
        let epoch = reg.open_panel(1, "notes", "main").unwrap();
        let recorded = |tag: &str| {
            reg.set_panel_locale(1, "notes", "main", epoch, tag);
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
        let first = completions.claim("a", "u", "p", "done");
        let second = completions.claim("a", "u", "p", "done");
        let shared = Arc::clone(&first);
        assert!(completions.is_live("a", "u", "p", "done"));
        assert!(!completions.is_live("a", "other", "p", "done"));
        drop(first);
        drop(second);
        assert!(
            completions.is_live("a", "u", "p", "done"),
            "a clone still holds it"
        );
        drop(shared);
        assert!(!completions.is_live("a", "u", "p", "done"));
    }

    #[test]
    fn panel_locale_is_kept_for_the_open_epoch_only() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false);
        let epoch = reg.open_panel(1, "notes", "main").unwrap();
        reg.set_panel_locale(1, "notes", "main", epoch + 1, "de");
        assert_eq!(
            reg.get(1)
                .unwrap()
                .lock()
                .get_panel("notes", "main")
                .unwrap()
                .locale,
            None
        );
        reg.set_panel_locale(1, "notes", "main", epoch, "pl");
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
        reg.register(1, "u", false);
        reg.register(2, "u", false);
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
        reg.register(1, "u", false);
        reg.register(2, "u", false);
        let a = reg.open_panel(1, "notes", "main").unwrap();
        let b = reg.open_panel(2, "notes", "main").unwrap();

        assert!(reg.close_panel(1, "notes", "main", a));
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
            reg.connections_with_panel(&["u"], "notes", Some("main"))
                .len(),
            1
        );
    }

    #[test]
    fn close_with_an_unknown_epoch_or_connection_is_silent() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false);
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
        reg.register(1, "alice", false);
        reg.register(2, "alice", false);
        reg.register(3, "bob", false);
        reg.open_panel(1, "notes", "main").unwrap();
        reg.open_panel(2, "notes", "graph").unwrap();
        reg.open_panel(3, "notes", "main").unwrap();

        let ids = |v: Vec<Arc<UiConnection>>| v.iter().map(|c| c.connection_id).collect::<Vec<_>>();
        assert_eq!(
            ids(reg.connections_with_panel(&["alice"], "notes", Some("main"))),
            vec![1]
        );
        assert_eq!(
            ids(reg.connections_with_panel(&["alice"], "notes", None)),
            vec![1, 2]
        );
        assert!(reg
            .connections_with_panel(&["alice"], "rag", None)
            .is_empty());
        assert_eq!(
            ids(reg.connections_with_panel(&["alice", "bob"], "notes", Some("main"))),
            vec![1, 3]
        );
        assert!(reg.connections_with_panel(&[], "notes", None).is_empty());
    }

    #[test]
    fn closing_a_panel_releases_its_ephemeral_keys_unless_shared() {
        use super::super::state_store::{AddonStateStore, Tier};
        let addon = "ui-session-ephemeral-test";
        let store = AddonStateStore::global();
        let reg = SessionRegistry::new();
        reg.register(1, "u", false);
        reg.register(2, "u", false);
        let a = reg.open_panel(1, addon, "main").unwrap();
        let b = reg.open_panel(2, addon, "main").unwrap();

        for key in ["sess:u:a", "shared"] {
            store
                .set(addon, key, b"x".to_vec(), Tier::Ephemeral)
                .unwrap();
            assert!(reg
                .get(1)
                .unwrap()
                .lock()
                .note_ephemeral_key(addon, "main", a, key));
        }
        assert!(reg
            .get(2)
            .unwrap()
            .lock()
            .note_ephemeral_key(addon, "main", b, "shared"));
        store
            .set(addon, "durable", b"d".to_vec(), Tier::Durable)
            .unwrap();
        assert!(reg
            .get(1)
            .unwrap()
            .lock()
            .note_ephemeral_key(addon, "main", a, "durable"));
        // A stale epoch is not tracked.
        assert!(!reg
            .get(1)
            .unwrap()
            .lock()
            .note_ephemeral_key(addon, "main", b, "x"));

        assert!(reg.close_panel(1, addon, "main", a));
        assert!(
            store.get(addon, "sess:u:a").is_none(),
            "per-tab key dropped"
        );
        assert!(
            store.get(addon, "shared").is_some(),
            "key of a live panel kept"
        );
        assert!(
            store.get(addon, "durable").is_some(),
            "durable never dropped here"
        );

        reg.remove(2);
        assert!(store.get(addon, "shared").is_none());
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
        reg.register(1, "u", false);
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
        reg.register(2, "u", false);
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
        // The ack offered into the full queue is kept as well.
        assert_eq!(
            state.enqueue(ack_item(4)),
            EnqueueOutcome::Overflowed(vec![])
        );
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
}
