// =============================================================================
// File: addon/ui_stream.rs
// Core-driven panel streams: an addon panel action hands its LLM stream to
// Core (`ui_stream_bind_llm_v1`) and returns at once; Core coalesces the
// chunks and writes them into the panel state (`StatePatch` through the
// connection's ordered UI outbox) until the stream ends, the addon cancels it,
// a newer call of the same `latest` / `stream` action starts, or the panel /
// connection goes away.
// A stream that ends on its own, or is replaced by a newer binding of its
// paths, may hand its text to a host-only completion action (`on_complete`),
// which the browser cannot call from the bind until the completion has run.
// Also the `[n]` citation filter bindings may apply to the text. A stream
// answered by a search flow ends with that run's citations: the final text is
// settled against them and the completion receives the cited fragments.
// Example:
//   ui_stream::bind_llm_stream(&registry, "notes", Some(&stamp), input, None)?;
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;
// The binding's clock is tokio's, so its stall and duration limits follow a
// paused runtime in tests.
use tokio::time::Instant;

use parking_lot::{Mutex, RwLock};
use tentaflow_sdk_spec::protocol::ui::bind::{PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
use tentaflow_sdk_spec::protocol::ui::state::StatePatch;
use tentaflow_sdk_spec::protocol::value::Value;
use tentaflow_sdk_spec::{UiPayload, UiStreamBindLlmInput};
use tracing::debug;

use super::errors::AbiError;
use super::host_functions::llm::{detach_stream, DetachedLlmStream, LlmStreamEvent};
use super::host_functions::ui::{route_ui_payload, RoutePolicy};
use super::rate_limiter::{AddonRateLimiter, ResourceType};
use super::ui_session::{
    ClosedPanel, CompletionClaim, CompletionMark, LaneTicket, SessionRegistry, SessionState,
    SupersedeKey, UiCallKind, UiCallStamp,
};

/// How often accumulated text is written into the panel. Tokens arrive far
/// faster than a person reads; one patch per interval keeps the socket and
/// the browser's re-render cost flat whatever the model's speed.
pub const STREAM_FLUSH_INTERVAL: Duration = Duration::from_millis(50);

/// Longest text a binding writes. Every patch carries the whole text, so the
/// cap bounds both one UI frame (the dashboard socket takes 1 MiB) and the
/// bytes re-sent per interval. A stream reaching it ends as if finished.
pub const MAX_STREAM_TEXT_BYTES: usize = 64 * 1024;

/// A binding whose stream produced nothing for this long ends (the backend
/// is stuck; the addon's own pull loop gave up at the same point). Before the
/// first token a settled step of the answering flow run counts as produced:
/// retrieval, rerank and a research agent run before any token exists.
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Hard ceiling of one binding, whatever the stream does.
const STREAM_MAX_DURATION: Duration = Duration::from_secs(180);

/// Live bindings one addon may have, over all users and panels. Binding takes
/// a stream out of the addon's own quota (`MAX_LLM_STREAMS_PER_ADDON`), so
/// without this cap every action could start another generation.
pub const MAX_BINDINGS_PER_ADDON: usize = 4;

/// Live bindings one panel instance may have, so one tab cannot take every
/// binding of the addon.
pub const MAX_BINDINGS_PER_PANEL: usize = 2;

/// Longest completion action id; an action id becomes part of a tool name.
const MAX_COMPLETION_ACTION_LEN: usize = 128;

/// Longest digit run of a citation marker: `usize::MAX` has 20 digits. A
/// longer run in brackets is prose, never a marker, in both the whole-text
/// and the streaming filter.
const MAX_CITATION_DIGITS: usize = 20;

// =============================================================================
// Citation filter
// =============================================================================

/// Removes complete `[n]` citation markers whose number falls outside
/// `1..=source_count`: a prompt numbers its sources, but nothing stops the
/// model from emitting `[7]` or `[99]`, which would render as citations
/// pointing at nothing. Brackets that are not a pure digit run of at most
/// [`MAX_CITATION_DIGITS`] (`[abc]`, a lone `[`) pass through verbatim.
pub fn strip_out_of_range_citations(text: &str, source_count: usize) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let next = match text[i..].find('[') {
            Some(p) => i + p,
            None => {
                out.push_str(&text[i..]);
                break;
            }
        };
        out.push_str(&text[i..next]);
        let mut j = next + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        let digits = j - (next + 1);
        if (1..=MAX_CITATION_DIGITS).contains(&digits) && j < bytes.len() && bytes[j] == b']' {
            // An unparsable digit run overflows to "invalid", not to a source.
            let keep = text[next + 1..j]
                .parse::<usize>()
                .map(|n| n >= 1 && n <= source_count)
                .unwrap_or(false);
            if keep {
                out.push_str(&text[next..=j]);
            }
            i = j + 1;
        } else {
            out.push('[');
            i = next + 1;
        }
    }
    out
}

/// Streaming form of [`strip_out_of_range_citations`]: a marker can be split
/// across chunks (`"… ["` + `"1234] …"`), so a trailing partial marker is held
/// back and re-joined with the next chunk. The held tail is `'['` plus at most
/// [`MAX_CITATION_DIGITS`] digits - any such run may still complete into a
/// marker the filter removes; a longer run is prose and flows through.
pub struct CitationFilter {
    source_count: usize,
    tail: String,
}

impl CitationFilter {
    pub fn new(source_count: usize) -> Self {
        Self {
            source_count,
            tail: String::new(),
        }
    }

    /// Filters one chunk; returns the text safe to display now.
    pub fn push(&mut self, chunk: &str) -> String {
        let mut joined = std::mem::take(&mut self.tail);
        joined.push_str(chunk);
        let keep = partial_marker_suffix_len(&joined);
        // '[' and digits are ASCII, so the cut always lands on a char boundary.
        let cut = joined.len() - keep;
        self.tail = joined[cut..].to_string();
        strip_out_of_range_citations(&joined[..cut], self.source_count)
    }

    /// Flushes the held tail at end of stream. An unterminated `"[2"` is
    /// prose at this point, not a marker, so it is emitted verbatim.
    pub fn finish(&mut self) -> String {
        std::mem::take(&mut self.tail)
    }
}

/// Byte length of the trailing partial marker (`'['` followed by at most
/// [`MAX_CITATION_DIGITS`] digits); 0 when the text ends outside a marker.
fn partial_marker_suffix_len(s: &str) -> usize {
    let b = s.as_bytes();
    let start = b.len().saturating_sub(MAX_CITATION_DIGITS + 1);
    (start..b.len())
        .find(|&i| b[i] == b'[' && b[i + 1..].iter().all(|c| c.is_ascii_digit()))
        .map(|i| b.len() - i)
        .unwrap_or(0)
}

// =============================================================================
// Binding table
// =============================================================================

struct Binding {
    connection_id: u64,
    addon_id: String,
    panel_id: String,
    panel_epoch: u64,
    supersede_key: Option<SupersedeKey>,
    text_path: StatePath,
    flag_path: StatePath,
    /// Refuses the binding's patches from the moment it is ended, even one
    /// the task is routing on another thread at that instant.
    ticket: Arc<LaneTicket>,
    /// Set right after the task is spawned.
    abort: Option<tokio::task::AbortHandle>,
    /// Present when the binding has a completion action: a replacement tells
    /// the task through it instead of aborting it.
    replaced_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Binding {
    /// Ended by a newer binding of one of its paths. With a completion action
    /// the task stops the stream itself and hands the text so far to it;
    /// without one this is an ordinary silent end.
    fn replace(mut self) {
        match self.replaced_tx.take() {
            Some(tx) => {
                // No patch of this binding may land once the newer one owns
                // the paths.
                self.ticket.supersede();
                let _ = tx.send(());
            }
            None => self.end(),
        }
    }

    fn end(self) {
        self.ticket.supersede();
        if let Some(abort) = self.abort {
            // Aborting drops the detached stream, which stops the generation.
            abort.abort();
        }
    }

    fn on_panel(&self, connection_id: u64, addon_id: &str, panel_epoch: u64) -> bool {
        self.connection_id == connection_id
            && self.panel_epoch == panel_epoch
            && self.addon_id == addon_id
    }

    fn same_panel(&self, other: &Binding) -> bool {
        self.on_panel(other.connection_id, &other.addon_id, other.panel_epoch)
    }

    /// Whether `newer` writes one of this binding's paths on its panel: two
    /// streams into one path would interleave, so `newer` replaces this one.
    fn replaced_by(&self, newer: &Binding) -> bool {
        self.same_panel(newer)
            && [&self.text_path, &self.flag_path]
                .iter()
                .any(|p| **p == newer.text_path || **p == newer.flag_path)
    }
}

#[derive(Default)]
struct Table {
    next_id: u64,
    bindings: HashMap<u64, Binding>,
}

/// A bound stream that ended on its own or was replaced, for the host-only
/// action the binding named in `on_complete`. `text` and `citations` are user
/// content: they go to the addon, never a log.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamCompletion {
    pub addon_id: String,
    pub connection_id: u64,
    /// Organization of the call that bound the stream.
    pub org_id: String,
    pub panel_id: String,
    pub panel_epoch: u64,
    /// Intent of the action that bound the stream.
    pub binding_intent: u64,
    pub action_id: String,
    /// The final text, after the citation filter, the settling of a search
    /// flow's references and the text cap.
    pub text: String,
    pub finish_reason: FinishReason,
    /// Present when a search flow answered and the stream reached its end
    /// (`stop` / `length`): the fragments the settled text cites, each with
    /// the number `n` the text uses for it (an empty list when it cites none).
    pub citations: Option<serde_json::Value>,
    /// Keeps `action_id` from the browser until the completion has run or
    /// will not run.
    pub claim: Option<Arc<CompletionClaim>>,
}

/// Why a bound stream ended on its own, as the completion action sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishReason {
    /// The backend finished the answer.
    Stop,
    /// The backend stopped at its token limit.
    Length,
    /// The backend failed or the stream broke off.
    Error,
    /// The text reached [`MAX_STREAM_TEXT_BYTES`].
    Cap,
    /// Nothing arrived for the stall timeout.
    Stall,
    /// The binding ran for its maximum duration.
    Deadline,
    /// A newer binding took over one of its paths; the text is partial.
    Replaced,
}

impl FinishReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::Error => "error",
            Self::Cap => "cap",
            Self::Stall => "stall",
            Self::Deadline => "deadline",
            Self::Replaced => "replaced",
        }
    }
}

/// Runs completion actions; installed by the dispatcher, which owns the lanes
/// and the addon manager. Called from the stream's task, so it must not block.
pub type CompletionRunner = Arc<dyn Fn(StreamCompletion) + Send + Sync>;

/// Live bindings of one session registry.
#[derive(Default)]
pub struct UiStreams {
    table: Mutex<Table>,
    completion_runner: RwLock<Option<CompletionRunner>>,
}

impl UiStreams {
    /// Sets who runs completion actions of this registry's bindings.
    pub fn set_completion_runner(&self, runner: CompletionRunner) {
        *self.completion_runner.write() = Some(runner);
    }

    fn complete(&self, done: StreamCompletion) {
        let runner = self.completion_runner.read().clone();
        match runner {
            Some(run) => run(done),
            None => debug!(
                addon = %done.addon_id,
                "ui stream completion dropped: no runner installed"
            ),
        }
    }

    /// Removes the bindings `matches` selects and ends them outside the lock.
    fn end_where(&self, matches: impl Fn(&Binding) -> bool) -> usize {
        let ended: Vec<Binding> = {
            let mut table = self.table.lock();
            let ids: Vec<u64> = table
                .bindings
                .iter()
                .filter(|(_, b)| matches(b))
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| table.bindings.remove(&id))
                .collect()
        };
        let count = ended.len();
        for binding in ended {
            binding.end();
        }
        count
    }

    /// The addon stopped (also on disable and uninstall).
    pub fn end_addon(&self, addon_id: &str) -> usize {
        self.end_where(|b| b.addon_id == addon_id)
    }

    /// The connection closed.
    pub fn end_connection(&self, connection_id: u64) -> usize {
        self.end_where(|b| b.connection_id == connection_id)
    }

    /// The panels closed, were reopened or reset. Epochs are unique in the
    /// process, so a panel of another connection is never touched.
    pub fn end_panels(&self, closed: &[ClosedPanel]) -> usize {
        if closed.is_empty() {
            return 0;
        }
        self.end_where(|b| {
            closed
                .iter()
                .any(|p| p.panel_epoch == b.panel_epoch && p.addon_id == b.addon_id)
        })
    }

    /// A newer `latest` / `stream` call of the action was admitted on the
    /// connection: the streams earlier calls of it bound are superseded.
    pub fn end_action(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_id: &str,
        key: &SupersedeKey,
    ) -> usize {
        self.end_where(|b| {
            b.connection_id == connection_id
                && b.addon_id == addon_id
                && b.panel_id == panel_id
                && b.supersede_key.as_ref() == Some(key)
        })
    }

    /// `ui_stream_cancel_v1`: the binding writing `text_path` on the panel.
    pub fn end_path(
        &self,
        connection_id: u64,
        addon_id: &str,
        panel_epoch: u64,
        text_path: &StatePath,
    ) -> usize {
        self.end_where(|b| {
            b.on_panel(connection_id, addon_id, panel_epoch) && &b.text_path == text_path
        })
    }

    /// Bindings alive right now.
    pub fn len(&self) -> usize {
        self.table.lock().bindings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Registers a binding before its stream is taken from the addon, so a
    /// refusal leaves the stream where it was. Bindings it will replace
    /// ([`Self::commit`]) do not count against the caps; a reservation does,
    /// so two concurrent binds cannot both pass the last free place.
    fn reserve(&self, binding: Binding) -> Result<u64, AbiError> {
        let mut table = self.table.lock();
        let (mut addon_live, mut panel_live) = (0, 0);
        for live in table.bindings.values() {
            if live.addon_id != binding.addon_id || live.replaced_by(&binding) {
                continue;
            }
            addon_live += 1;
            if live.same_panel(&binding) {
                panel_live += 1;
            }
        }
        if addon_live >= MAX_BINDINGS_PER_ADDON || panel_live >= MAX_BINDINGS_PER_PANEL {
            return Err(AbiError::QuotaExceeded);
        }
        table.next_id += 1;
        let id = table.next_id;
        table.bindings.insert(id, binding);
        Ok(id)
    }

    /// Makes a reservation the binding of its paths: every other binding of
    /// the panel writing one of them is replaced. False when the reservation
    /// itself was ended meanwhile (panel closed, connection gone, addon stopped).
    fn commit(&self, id: u64) -> bool {
        let ended: Vec<Binding> = {
            let mut table = self.table.lock();
            let Some(binding) = table.bindings.get(&id) else {
                return false;
            };
            let replaced: Vec<u64> = table
                .bindings
                .iter()
                .filter(|(other, b)| **other != id && b.replaced_by(binding))
                .map(|(other, _)| *other)
                .collect();
            replaced
                .into_iter()
                .filter_map(|other| table.bindings.remove(&other))
                .collect()
        };
        for binding in ended {
            binding.replace();
        }
        true
    }

    /// Gives the binding its task handle; a binding ended in between gets
    /// its task aborted right away.
    fn attach(&self, id: u64, abort: tokio::task::AbortHandle) {
        match self.table.lock().bindings.get_mut(&id) {
            Some(binding) => binding.abort = Some(abort),
            None => abort.abort(),
        }
    }

    fn end_id(&self, id: u64) {
        let ended = self.table.lock().bindings.remove(&id);
        if let Some(binding) = ended {
            binding.end();
        }
    }

    /// The task finished on its own; false when the binding had already been
    /// ended (cancel, supersede, close, ...) by the time it got here.
    fn forget(&self, id: u64) -> bool {
        self.table.lock().bindings.remove(&id).is_some()
    }
}

// =============================================================================
// Binding a stream
// =============================================================================

/// Paths a binding may write: non-empty, outside the reserved roots, distinct
/// and neither inside the other (a `Set` of the outer one would erase the
/// inner one on every flush).
fn check_paths(text_path: &StatePath, flag_path: &StatePath) -> Result<(), AbiError> {
    for path in [text_path, flag_path] {
        let Some(PathSegment::Key(root)) = path.segments.first() else {
            return Err(AbiError::Operation);
        };
        SessionState::validate_state_path_writable(root).map_err(|_| AbiError::Permission)?;
    }
    let (short, long) = if text_path.len() <= flag_path.len() {
        (text_path, flag_path)
    } else {
        (flag_path, text_path)
    };
    if long.segments.starts_with(&short.segments) {
        return Err(AbiError::Conflict);
    }
    Ok(())
}

fn patch_for(
    stamp: &UiCallStamp,
    addon_id: &str,
    paths: &BoundPaths,
    text: &str,
    streaming: bool,
) -> UiPayload {
    UiPayload::StatePatch(StatePatch {
        addon_id: addon_id.to_owned(),
        panel_id: stamp.panel_id.clone(),
        panel_epoch: stamp.panel_epoch,
        // The host assigns both revisions on the way out.
        base_revision: 0,
        new_revision: 0,
        ops: vec![
            PatchOp {
                path: paths.text_path.clone(),
                op: PatchOpKind::Set {
                    value: Value::Text(text.to_owned()),
                },
            },
            PatchOp {
                path: paths.flag_path.clone(),
                op: PatchOpKind::Set {
                    value: Value::Bool(streaming),
                },
            },
        ],
    })
}

struct BoundPaths {
    text_path: StatePath,
    flag_path: StatePath,
}

/// A completion action is host-only: Core alone runs it, so it must not be an
/// action the browser may call. Its id has the shape of an action id (1 to
/// [`MAX_COMPLETION_ACTION_LEN`] bytes of ASCII letters, digits, `_`, `-`,
/// `.`), and the `__` prefix is reserved for the host.
pub(crate) fn check_completion_action(action_id: &str) -> Result<(), AbiError> {
    let shaped = !action_id.is_empty()
        && action_id.len() <= MAX_COMPLETION_ACTION_LEN
        && !action_id.starts_with("__")
        && action_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if shaped {
        Ok(())
    } else {
        Err(AbiError::Operation)
    }
}

/// Binds the calling addon's LLM stream `input.callback_id` to the calling
/// panel. Any browser action may bind, on any lane: a binding ends anyway on
/// rebind, cancel, close and disconnect, and a `serial` action (live captions)
/// must keep every call instead of superseding the previous one. A newer call
/// of a `latest` / `stream` action still ends what its earlier calls bound.
/// On success the stream has left the addon's quota, the panel shows
/// `flag_path = true` and an empty text, and a task carries the rest. An
/// `on_complete` id must be well formed and must NOT be an action the panel
/// declares (`Operation` otherwise, the stream staying with the addon). Over
/// [`MAX_BINDINGS_PER_ADDON`] or [`MAX_BINDINGS_PER_PANEL`] live bindings the
/// bind is refused with `QuotaExceeded` and the stream stays with the addon.
pub fn bind_llm_stream(
    registry: &Arc<SessionRegistry>,
    addon_id: &str,
    call: Option<&UiCallStamp>,
    input: UiStreamBindLlmInput,
    rate_limiter: Option<Arc<AddonRateLimiter>>,
) -> Result<(), AbiError> {
    let call = call.ok_or(AbiError::Operation)?;
    match call.kind {
        UiCallKind::Action => {}
        UiCallKind::ServerCall | UiCallKind::AuthReplay | UiCallKind::PanelOpen
        | UiCallKind::StreamCompletion | UiCallKind::Background => return Err(AbiError::Operation),
    }
    if call.ticket.is_superseded() {
        return Err(AbiError::Operation);
    }
    check_paths(&input.text_path, &input.flag_path)?;
    if let Some(action_id) = &input.on_complete {
        check_completion_action(action_id)?;
        // A declared action is one the browser may call with any params: the
        // completion and a real action must never share an id.
        let declared = registry.get(call.connection_id).is_some_and(|connection| {
            connection
                .lock()
                .validate_action(addon_id, &call.panel_id, action_id)
                .is_ok()
        });
        if declared {
            return Err(AbiError::Operation);
        }
    }
    let runtime = tokio::runtime::Handle::try_current().map_err(|_| AbiError::Operation)?;
    // From here until the completion has run, the browser cannot call it.
    let claim = match &input.on_complete {
        Some(action_id) => {
            let user_id = registry
                .get(call.connection_id)
                .map(|connection| connection.user_id.clone())
                .ok_or(AbiError::Operation)?;
            Some(
                registry
                    .completions()
                    .claim(&call.org_id, addon_id, &user_id, &call.panel_id, action_id),
            )
        }
        None => None,
    };

    let stamp = UiCallStamp {
        kind: UiCallKind::Background,
        ticket: LaneTicket::new(),
        ..call.clone()
    };
    let paths = BoundPaths {
        text_path: input.text_path,
        flag_path: input.flag_path,
    };

    // Registered before anything is sent: a close racing with this call finds
    // the binding (its task, spawned below, is then aborted on attach). The
    // caps are checked here, before the stream leaves the addon's registry.
    let (replaced_tx, replaced_rx) = match input.on_complete {
        Some(_) => {
            let (tx, rx) = tokio::sync::oneshot::channel();
            (Some(tx), Some(rx))
        }
        None => (None, None),
    };
    let streams = registry.streams();
    let id = streams.reserve(Binding {
        connection_id: stamp.connection_id,
        addon_id: addon_id.to_owned(),
        panel_id: stamp.panel_id.clone(),
        panel_epoch: stamp.panel_epoch,
        supersede_key: stamp.supersede_key.clone(),
        text_path: paths.text_path.clone(),
        flag_path: paths.flag_path.clone(),
        ticket: Arc::clone(&stamp.ticket),
        abort: None,
        replaced_tx,
    })?;
    let stream = match detach_stream(addon_id, input.callback_id) {
        Ok(stream) => stream,
        Err(e) => {
            streams.end_id(id);
            return Err(e);
        }
    };
    // An older binding of these paths ends only now that this one has its
    // stream; a reservation ended meanwhile drops the stream with it.
    if !streams.commit(id) {
        return Err(AbiError::Operation);
    }

    // The first patch proves the panel is open under the call's epoch; a
    // refusal drops the stream with the binding.
    if route_ui_payload(
        registry,
        addon_id,
        None,
        Some(&stamp),
        CompletionMark::now(),
        stamp.ticket.call(),
        patch_for(&stamp, addon_id, &paths, "", true),
        &RoutePolicy::default(),
    )
    .is_err()
    {
        streams.end_id(id);
        return Err(AbiError::Operation);
    }
    debug!(
        addon = %addon_id,
        binding = id,
        connection = stamp.connection_id,
        citations = ?input.citation_sources,
        on_complete = input.on_complete.is_some(),
        "ui stream bound"
    );

    let task = StreamTask {
        id,
        registry: Arc::downgrade(registry),
        addon_id: addon_id.to_owned(),
        stamp,
        paths,
        citations: input
            .citation_sources
            .map(|n| CitationFilter::new(n as usize)),
        on_complete: input.on_complete,
        claim,
        rate_limiter,
    };
    let handle = runtime.spawn(task.run(stream, replaced_rx));
    streams.attach(id, handle.abort_handle());
    Ok(())
}

/// The backend's own reason for a finished stream: only "length" is told
/// apart, every other completed answer (stop, a content filter, ...) is a stop.
fn finished_reason(backend: Option<&str>) -> FinishReason {
    match backend {
        Some("length") => FinishReason::Length,
        _ => FinishReason::Stop,
    }
}

struct StreamTask {
    id: u64,
    registry: Weak<SessionRegistry>,
    addon_id: String,
    stamp: UiCallStamp,
    paths: BoundPaths,
    citations: Option<CitationFilter>,
    on_complete: Option<String>,
    claim: Option<Arc<CompletionClaim>>,
    rate_limiter: Option<Arc<AddonRateLimiter>>,
}

impl StreamTask {
    async fn run(
        mut self,
        mut stream: DetachedLlmStream,
        mut replaced_rx: Option<tokio::sync::oneshot::Receiver<()>>,
    ) {
        let started = Instant::now();
        let mut last_event = started;
        let mut text = String::new();
        let mut dirty = false;
        let mut unbilled_bytes = 0usize;
        let mut tick = tokio::time::interval(STREAM_FLUSH_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut replace_open = replaced_rx.is_some();
        let mut given_citations: Option<serde_json::Value> = None;
        let mut first_token_seen = false;

        // `None`: the panel refused a patch - closed, reopened, or the
        // binding ended or replaced meanwhile.
        let end: Option<FinishReason> = loop {
            tokio::select! {
                event = stream.recv() => match event {
                    Some(LlmStreamEvent::Chunk(chunk)) => {
                        last_event = Instant::now();
                        first_token_seen = true;
                        unbilled_bytes += chunk.len();
                        let shown = match self.citations.as_mut() {
                            Some(filter) => filter.push(&chunk),
                            None => chunk,
                        };
                        dirty |= !shown.is_empty();
                        if !append_capped(&mut text, &shown) {
                            break Some(FinishReason::Cap);
                        }
                    }
                    // A flow step is liveness while the answer has not begun;
                    // once tokens flow, only tokens are.
                    Some(LlmStreamEvent::Step) => {
                        if !first_token_seen {
                            last_event = Instant::now();
                        }
                    }
                    Some(LlmStreamEvent::Done { finish_reason, citations }) => {
                        given_citations = citations;
                        break Some(finished_reason(finish_reason.as_deref()));
                    }
                    Some(LlmStreamEvent::Error(_)) | None => break Some(FinishReason::Error),
                },
                replaced = async {
                    match replaced_rx.as_mut() {
                        Some(rx) => rx.await.is_ok(),
                        None => std::future::pending().await,
                    }
                }, if replace_open => {
                    if replaced {
                        break Some(FinishReason::Replaced);
                    }
                    // The binding was dropped without a replacement; its
                    // ending aborts this task.
                    replace_open = false;
                }
                _ = tick.tick() => {
                    if dirty {
                        self.bill(&mut unbilled_bytes);
                        if !self.flush(&text, true) {
                            break None;
                        }
                        dirty = false;
                    }
                    let now = Instant::now();
                    if now.duration_since(started) >= STREAM_MAX_DURATION {
                        break Some(FinishReason::Deadline);
                    }
                    if now.duration_since(last_event) >= STREAM_STALL_TIMEOUT {
                        break Some(FinishReason::Stall);
                    }
                }
            }
        };
        // Stop the generation before the last write: nothing more is read.
        drop(stream);
        if let Some(filter) = self.citations.as_mut() {
            let tail = filter.finish();
            append_capped(&mut text, &tail);
        }
        let citations = given_citations.map(|given| settle_answer(&mut text, &given));
        self.bill(&mut unbilled_bytes);
        // Whoever took the binding out of the table either replaced it (the
        // newer binding owns the paths, nothing more is written) or ended it
        // silently (cancel, supersede, close, disconnect, addon stop). The
        // remover decides right after the removal, so waiting is short; a
        // silent end aborts this task while it waits.
        let replacement = async {
            match replaced_rx.as_mut() {
                Some(rx) if replace_open => rx.await.is_ok().then_some(FinishReason::Replaced),
                _ => None,
            }
        };
        let finish = match end {
            Some(FinishReason::Replaced) => Some(FinishReason::Replaced),
            // The last patch landing proves the panel is still open under
            // the binding's epoch, and taking the binding out of the table
            // proves nobody ended it first (they remove it under the same
            // lock).
            Some(reason) => {
                let delivered = self.flush(&text, false);
                if self.forget() {
                    delivered.then_some(reason)
                } else {
                    replacement.await
                }
            }
            None => {
                if self.forget() {
                    None
                } else {
                    replacement.await
                }
            }
        };
        debug!(
            addon = %self.addon_id,
            binding = self.id,
            text_bytes = text.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            end = end.map_or("refused", FinishReason::as_str),
            completes = finish.map(FinishReason::as_str),
            "ui stream ended"
        );
        let Some(finish) = finish else {
            return;
        };
        if let (Some(action_id), Some(registry)) = (self.on_complete, self.registry.upgrade()) {
            registry.streams().complete(StreamCompletion {
                addon_id: self.addon_id,
                connection_id: self.stamp.connection_id,
                org_id: self.stamp.org_id,
                panel_id: self.stamp.panel_id,
                panel_epoch: self.stamp.panel_epoch,
                binding_intent: self.stamp.intent,
                action_id,
                text,
                finish_reason: finish,
                citations,
                claim: self.claim,
            });
        }
    }

    /// Writes the current text; false once the panel can no longer take it
    /// (closed, reopened, reset, connection gone, binding ended).
    fn flush(&self, text: &str, streaming: bool) -> bool {
        let Some(registry) = self.registry.upgrade() else {
            return false;
        };
        route_ui_payload(
            &registry,
            &self.addon_id,
            None,
            Some(&self.stamp),
            CompletionMark::now(),
            self.stamp.ticket.call(),
            patch_for(&self.stamp, &self.addon_id, &self.paths, text, streaming),
            &RoutePolicy::default(),
        )
        .is_ok()
    }

    /// Token usage, estimated like `llm_generate_stream_next` does per batch.
    fn bill(&self, unbilled_bytes: &mut usize) {
        if *unbilled_bytes == 0 {
            return;
        }
        if let Some(limiter) = &self.rate_limiter {
            let tokens = (*unbilled_bytes / 4).max(1) as u64;
            limiter.record_usage(&self.addon_id, ResourceType::LlmTokens, tokens);
        }
        *unbilled_bytes = 0;
    }

    fn forget(&self) -> bool {
        self.registry
            .upgrade()
            .is_some_and(|registry| registry.streams().forget(self.id))
    }
}

/// Settles a search flow's answer like every other reader of one does (the
/// project chat, `flow.knowledge_ask`): each bracketed reference is checked
/// against the fragments the model was given, the text keeps plain `[n]`, and
/// the result lists only the cited fragments, each with its `n`. The final
/// patch and the completion then show the same text.
fn settle_answer(text: &mut String, given: &serde_json::Value) -> serde_json::Value {
    let settled = crate::project_studio::citations::settle(text, Some(given));
    text.clear();
    append_capped(text, &settled.text);
    settled
        .citations
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()))
}

/// Appends up to [`MAX_STREAM_TEXT_BYTES`] in total, cutting on a char
/// boundary; false when the cap was reached.
fn append_capped(text: &mut String, piece: &str) -> bool {
    let room = MAX_STREAM_TEXT_BYTES.saturating_sub(text.len());
    if piece.len() <= room {
        text.push_str(piece);
        return true;
    }
    let mut cut = room;
    while !piece.is_char_boundary(cut) {
        cut -= 1;
    }
    text.push_str(&piece[..cut]);
    false
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::host_functions::llm::{
        register_test_stream, registered_streams, MAX_LLM_STREAMS_PER_ADDON,
    };
    use crate::addon::host_functions::ui::cancel_stream;
    use crate::addon::ui_session::UiOutbox;
    use crate::dispatch::ui_lanes::{LaneJob, LaneKey, UiLanes};
    use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
    use tentaflow_sdk_spec::{Envelope, UiStreamCancelInput};
    use tokio::sync::mpsc;

    const CONN: u64 = 7;
    const PANEL: &str = "main";

    fn addon() -> String {
        format!("ui-stream-{}", uuid::Uuid::new_v4())
    }

    fn path(keys: &[&str]) -> StatePath {
        StatePath::new(keys.iter().map(|k| PathSegment::Key((*k).into())).collect())
    }

    fn text_path() -> StatePath {
        path(&["answer", "text"])
    }

    fn flag_path() -> StatePath {
        path(&["answer", "streaming"])
    }

    struct Panel {
        registry: Arc<SessionRegistry>,
        outbox: Arc<UiOutbox>,
        epoch: u64,
        addon: String,
    }

    /// Opens a panel whose shell is registered: state messages wait for it.
    fn open_panel_on(registry: &SessionRegistry, conn: u64, addon: &str) -> u64 {
        let epoch = registry.open_panel(conn, addon, PANEL).unwrap();
        registry
            .get(conn)
            .unwrap()
            .lock()
            .register_shell(
                addon,
                PANEL,
                epoch,
                Default::default(),
                Default::default(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap();
        epoch
    }

    fn open_panel() -> Panel {
        let registry = Arc::new(SessionRegistry::new());
        let outbox = registry.register(CONN, "user-1", false, SessionRegistry::test_org());
        let addon = addon();
        let epoch = open_panel_on(&registry, CONN, &addon);
        Panel {
            registry,
            outbox,
            epoch,
            addon,
        }
    }

    fn stamp(panel: &Panel, intent: u64, lane: ActionLane, action: &str) -> UiCallStamp {
        UiCallStamp {
            connection_id: CONN,
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            panel_id: PANEL.into(),
            panel_epoch: panel.epoch,
            intent,
            kind: UiCallKind::Action,
            lane,
            supersede_key: Some(SupersedeKey::Action(action.into())),
            ticket: LaneTicket::new(),
        }
    }

    fn input(callback_id: i32, citation_sources: Option<u32>) -> UiStreamBindLlmInput {
        UiStreamBindLlmInput {
            callback_id,
            text_path: text_path(),
            flag_path: flag_path(),
            citation_sources,
            on_complete: None,
        }
    }

    fn bind(
        panel: &Panel,
        stamp: &UiCallStamp,
        input: UiStreamBindLlmInput,
    ) -> Result<(), AbiError> {
        bind_llm_stream(&panel.registry, &panel.addon, Some(stamp), input, None)
    }

    /// (text, streaming, base, new, basis, correlation) of every queued patch.
    type Seen = (String, bool, u64, u64, Option<u64>, Option<u64>);

    fn drain(outbox: &UiOutbox) -> Vec<Seen> {
        std::iter::from_fn(|| outbox.pop_encoded())
            .map(|bytes| {
                let env: Envelope<UiPayload> = minicbor::decode(&bytes).unwrap();
                let UiPayload::StatePatch(p) = env.payload else {
                    panic!("expected StatePatch, got {:?}", env.payload)
                };
                let mut text = None;
                let mut streaming = None;
                // A binding writes its text first, then its flag.
                assert_eq!(p.ops.len(), 2);
                for op in p.ops {
                    match op.op {
                        PatchOpKind::Set {
                            value: Value::Text(t),
                        } => text = Some(t),
                        PatchOpKind::Set {
                            value: Value::Bool(b),
                        } => streaming = Some(b),
                        other => panic!("unexpected op {other:?}"),
                    }
                }
                (
                    text.unwrap(),
                    streaming.unwrap(),
                    p.base_revision,
                    p.new_revision,
                    env.basis_seq,
                    env.correlation_id,
                )
            })
            .collect()
    }

    async fn stream_closed(tx: &mpsc::Sender<LlmStreamEvent>) -> bool {
        tokio::time::timeout(Duration::from_secs(2), tx.closed())
            .await
            .is_ok()
    }

    async fn wait_unbound(registry: &SessionRegistry) {
        for _ in 0..400 {
            if registry.streams().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("binding did not end");
    }

    /// After a binding ended nothing more reaches the panel, even when the
    /// old producer keeps trying.
    async fn assert_silent(panel: &Panel, tx: &mpsc::Sender<LlmStreamEvent>) {
        let _ = tx.try_send(LlmStreamEvent::Chunk("late".into()));
        tokio::time::sleep(STREAM_FLUSH_INTERVAL * 3).await;
        assert!(
            drain(&panel.outbox).is_empty(),
            "an ended binding wrote again"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn twenty_chunks_become_coalesced_patches_with_host_revisions() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let s = stamp(&panel, 40, ActionLane::Stream, "search");
        bind(&panel, &s, input(cb, Some(2))).unwrap();
        assert_eq!(
            registered_streams(&panel.addon),
            0,
            "bound stream left the quota"
        );

        // [7] is out of range and arrives split across two chunks; [1] stays.
        let mut chunks: Vec<String> = (0..18).map(|i| format!("w{i} ")).collect();
        chunks.insert(5, "fakt [".into());
        chunks.insert(6, "7] i [1] ".into());
        assert_eq!(chunks.len(), 20);
        for chunk in &chunks {
            tx.send(LlmStreamEvent::Chunk(chunk.clone())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        tx.send(LlmStreamEvent::Done {
            finish_reason: Some("stop".into()),
            citations: None,
        })
        .await
        .unwrap();
        wait_unbound(&panel.registry).await;

        let seen = drain(&panel.outbox);
        let expected = chunks.concat().replace("[7]", "");
        let first = seen.first().unwrap();
        let last = seen.last().unwrap();
        assert_eq!(
            (first.0.as_str(), first.1),
            ("", true),
            "bind shows the stream at once"
        );
        assert_eq!((last.0.as_str(), last.1), (expected.as_str(), false));
        assert!(last.0.contains("[1]") && !last.0.contains("[7]"));
        assert!(seen.len() > 2, "text arrived while streaming");
        assert!(
            seen.len() < chunks.len(),
            "chunks are coalesced, got {}",
            seen.len()
        );
        for (i, (text, streaming, base, new, basis, correlation)) in seen.iter().enumerate() {
            assert_eq!(
                (*base, *new),
                (i as u64, i as u64 + 1),
                "gap-free host revisions"
            );
            assert_eq!(*basis, Some(40), "basis is the binding action's intent");
            assert_eq!(*correlation, None);
            assert_eq!(*streaming, i + 1 < seen.len());
            assert!(expected.starts_with(text.as_str()), "text only grows");
        }
        assert!(tx.is_closed(), "the stream is dropped at its end");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn binding_returns_the_slot_to_the_addon_quota() {
        let panel = open_panel();
        let mut senders = Vec::new();
        let mut ids = Vec::new();
        for _ in 0..MAX_LLM_STREAMS_PER_ADDON {
            let (id, tx) = register_test_stream(&panel.addon).unwrap();
            ids.push(id);
            senders.push(tx);
        }
        assert_eq!(
            register_test_stream(&panel.addon).unwrap_err(),
            AbiError::QuotaExceeded
        );
        let s = stamp(&panel, 3, ActionLane::Stream, "search");
        bind(&panel, &s, input(ids[0], None)).unwrap();
        assert_eq!(
            registered_streams(&panel.addon),
            MAX_LLM_STREAMS_PER_ADDON - 1
        );
        let (_, _tx) = register_test_stream(&panel.addon).expect("a slot is free again");
        panel.registry.remove(CONN);
        crate::addon::host_functions::llm::cleanup_addon_streams(&panel.addon);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rebinding_the_same_path_ends_the_earlier_stream() {
        let panel = open_panel();
        let (first, tx_first) = register_test_stream(&panel.addon).unwrap();
        let (second, tx_second) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(first, None),
        )
        .unwrap();
        bind(
            &panel,
            &stamp(&panel, 6, ActionLane::Stream, "summary"),
            input(second, None),
        )
        .unwrap();

        assert!(
            stream_closed(&tx_first).await,
            "the replaced stream stops generating"
        );
        assert_eq!(panel.registry.streams().len(), 1);
        drain(&panel.outbox);
        assert_silent(&panel, &tx_first).await;

        tx_second
            .send(LlmStreamEvent::Chunk("nowy".into()))
            .await
            .unwrap();
        tx_second
            .send(LlmStreamEvent::Done {
                finish_reason: None,
                citations: None,
            })
            .await
            .unwrap();
        wait_unbound(&panel.registry).await;
        let last = drain(&panel.outbox).pop().unwrap();
        assert_eq!((last.0.as_str(), last.1, last.4), ("nowy", false, Some(6)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_newer_stream_call_of_the_action_ends_the_bound_stream() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let (other_cb, tx_other) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(cb, None),
        )
        .unwrap();
        let mut other_input = input(other_cb, None);
        other_input.text_path = path(&["summary", "text"]);
        other_input.flag_path = path(&["summary", "streaming"]);
        bind(
            &panel,
            &stamp(&panel, 6, ActionLane::Stream, "summarize"),
            other_input,
        )
        .unwrap();

        let lanes = Arc::new(UiLanes::for_sessions(Arc::clone(&panel.registry)));
        let key = LaneKey {
            addon_id: panel.addon.clone(),
            user_id: "user-1".into(),
            panel_id: PANEL.into(),
        };
        let submit = |lane: ActionLane, action: &str| {
            lanes.submit(
                key.clone(),
                LaneJob {
                    connection_id: CONN,
                    supersede_key: Some(SupersedeKey::Action(action.into())),
                    lane,
                    host_only: false,
                    ticket: LaneTicket::new(),
                    run: Box::new(|| {}),
                    reject: Box::new(|_| {}),
                },
            )
        };
        // A serial call of the same action, or a stream call of another
        // action, leaves the stream alone.
        submit(ActionLane::Serial, "search");
        submit(ActionLane::Stream, "open_note");
        tokio::time::sleep(STREAM_FLUSH_INTERVAL).await;
        assert!(!tx.is_closed());

        submit(ActionLane::Stream, "search");
        assert!(
            stream_closed(&tx).await,
            "superseded stream stops generating"
        );
        assert!(!tx_other.is_closed(), "another action's stream keeps going");
        assert_eq!(panel.registry.streams().len(), 1);
        drain(&panel.outbox);
        assert_silent(&panel, &tx).await;
        panel.registry.remove(CONN);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_ends_the_binding_of_that_path_only_once() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let s = stamp(&panel, 5, ActionLane::Stream, "search");
        bind(&panel, &s, input(cb, None)).unwrap();
        tx.send(LlmStreamEvent::Chunk("abc".into())).await.unwrap();

        // The cancelling call is another action of the same panel instance.
        let stop = stamp(&panel, 9, ActionLane::Serial, "stop");
        let other_path = UiStreamCancelInput {
            text_path: path(&["other"]),
        };
        assert_eq!(
            cancel_stream(&panel.registry, &panel.addon, Some(&stop), &other_path),
            AbiError::StreamNotFound
        );
        let cancel = UiStreamCancelInput {
            text_path: text_path(),
        };
        assert_eq!(
            cancel_stream(&panel.registry, &panel.addon, None, &cancel),
            AbiError::Operation,
            "a call painting no panel addresses no binding"
        );
        assert_eq!(
            cancel_stream(&panel.registry, "someone-else", Some(&stop), &cancel),
            AbiError::StreamNotFound
        );
        assert_eq!(
            cancel_stream(&panel.registry, &panel.addon, Some(&stop), &cancel),
            AbiError::Ok
        );
        assert!(stream_closed(&tx).await);
        drain(&panel.outbox);
        assert_silent(&panel, &tx).await;
        assert_eq!(
            cancel_stream(&panel.registry, &panel.addon, Some(&stop), &cancel),
            AbiError::StreamNotFound
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_the_panel_ends_the_binding() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(cb, None),
        )
        .unwrap();
        assert!(panel
            .registry
            .close_panel(CONN, &panel.addon, PANEL, panel.epoch));
        assert!(stream_closed(&tx).await);
        assert!(panel.registry.streams().is_empty());
        drain(&panel.outbox);
        assert_silent(&panel, &tx).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reopening_the_panel_ends_the_binding() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(cb, None),
        )
        .unwrap();
        // A resync is a close + open: the new epoch replaces the old panel.
        panel
            .registry
            .open_panel(CONN, &panel.addon, PANEL)
            .unwrap();
        assert!(stream_closed(&tx).await);
        assert!(panel.registry.streams().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disconnecting_ends_the_binding() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(cb, None),
        )
        .unwrap();
        panel.registry.remove(CONN);
        assert!(stream_closed(&tx).await);
        assert!(panel.registry.streams().is_empty());
        drain(&panel.outbox);
        assert_silent(&panel, &tx).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_live_browser_action_may_bind() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let mut open = stamp(&panel, 5, ActionLane::Stream, "search");
        open.kind = UiCallKind::ServerCall;
        assert_eq!(bind(&panel, &open, input(cb, None)), Err(AbiError::Operation));
        open.kind = UiCallKind::PanelOpen;
        assert_eq!(
            bind(&panel, &open, input(cb, None)),
            Err(AbiError::Operation)
        );
        assert_eq!(
            bind_llm_stream(&panel.registry, &panel.addon, None, input(cb, None), None),
            Err(AbiError::Operation),
            "a call painting no panel cannot bind"
        );
        let superseded = stamp(&panel, 5, ActionLane::Stream, "search");
        superseded.ticket.supersede();
        assert_eq!(
            bind(&panel, &superseded, input(cb, None)),
            Err(AbiError::Operation)
        );

        // Refusals leave the stream with the addon, still generating.
        assert_eq!(registered_streams(&panel.addon), 1);
        assert!(!tx.is_closed());
        assert!(drain(&panel.outbox).is_empty());
        crate::addon::host_functions::llm::cleanup_addon_streams(&panel.addon);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn another_addons_stream_cannot_be_bound() {
        let panel = open_panel();
        let owner = addon();
        let (cb, tx) = register_test_stream(&owner).unwrap();
        let s = stamp(&panel, 5, ActionLane::Stream, "search");
        assert_eq!(
            bind(&panel, &s, input(cb, None)),
            Err(AbiError::StreamNotFound)
        );
        assert_eq!(registered_streams(&owner), 1);
        assert!(!tx.is_closed());
        assert!(panel.registry.streams().is_empty());
        crate::addon::host_functions::llm::cleanup_addon_streams(&owner);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn paths_must_be_writable_and_apart() {
        let panel = open_panel();
        let (cb, _tx) = register_test_stream(&panel.addon).unwrap();
        let s = stamp(&panel, 5, ActionLane::Stream, "search");
        let with = |text: StatePath, flag: StatePath| UiStreamBindLlmInput {
            callback_id: cb,
            text_path: text,
            flag_path: flag,
            citation_sources: None,
            on_complete: None,
        };
        assert_eq!(
            bind(&panel, &s, with(path(&["__system", "x"]), flag_path())),
            Err(AbiError::Permission)
        );
        assert_eq!(
            bind(
                &panel,
                &s,
                with(path(&["answer"]), path(&["answer", "busy"]))
            ),
            Err(AbiError::Conflict)
        );
        assert_eq!(
            bind(&panel, &s, with(text_path(), text_path())),
            Err(AbiError::Conflict)
        );
        assert_eq!(
            bind(&panel, &s, with(StatePath::default(), flag_path())),
            Err(AbiError::Operation)
        );
        assert_eq!(registered_streams(&panel.addon), 1);
        crate::addon::host_functions::llm::cleanup_addon_streams(&panel.addon);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bind_to_a_closed_panel_drops_the_stream() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let s = stamp(&panel, 5, ActionLane::Stream, "search");
        panel
            .registry
            .close_panel(CONN, &panel.addon, PANEL, panel.epoch);
        assert_eq!(bind(&panel, &s, input(cb, None)), Err(AbiError::Operation));
        assert!(stream_closed(&tx).await);
        assert!(panel.registry.streams().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn text_stops_at_the_cap_and_the_stream_ends() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(cb, None),
        )
        .unwrap();
        let big = "ż".repeat(MAX_STREAM_TEXT_BYTES / 2 + 10);
        tx.send(LlmStreamEvent::Chunk(big)).await.unwrap();
        assert!(stream_closed(&tx).await);
        wait_unbound(&panel.registry).await;
        let last = drain(&panel.outbox).pop().unwrap();
        assert!(!last.1);
        assert!(last.0.len() <= MAX_STREAM_TEXT_BYTES);
        assert!(
            last.0.len() > MAX_STREAM_TEXT_BYTES - 2,
            "cut on a char boundary"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_stream_clears_the_flag_and_keeps_the_text() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            input(cb, Some(3)),
        )
        .unwrap();
        tx.send(LlmStreamEvent::Chunk("częściowa [2".into()))
            .await
            .unwrap();
        tx.send(LlmStreamEvent::Error("backend down".into()))
            .await
            .unwrap();
        wait_unbound(&panel.registry).await;
        let last = drain(&panel.outbox).pop().unwrap();
        // The held partial marker is prose once the stream ended.
        assert_eq!((last.0.as_str(), last.1), ("częściowa [2", false));
    }

    fn input_at(callback_id: i32, root: &str) -> UiStreamBindLlmInput {
        UiStreamBindLlmInput {
            callback_id,
            text_path: path(&[root, "text"]),
            flag_path: path(&[root, "streaming"]),
            citation_sources: None,
            on_complete: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bindings_are_capped_per_panel_and_the_refused_stream_stays_with_the_addon() {
        let panel = open_panel();
        let s = stamp(&panel, 5, ActionLane::Stream, "search");
        let mut senders = Vec::new();
        for i in 0..MAX_BINDINGS_PER_PANEL {
            let (cb, tx) = register_test_stream(&panel.addon).unwrap();
            bind(&panel, &s, input_at(cb, &format!("a{i}"))).unwrap();
            senders.push(tx);
        }
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        assert_eq!(
            bind(&panel, &s, input_at(cb, "one-more")),
            Err(AbiError::QuotaExceeded)
        );
        assert_eq!(
            registered_streams(&panel.addon),
            1,
            "refused stream stays registered"
        );
        assert!(!tx.is_closed());
        // Rebinding a path the panel already streams to replaces, not adds.
        bind(&panel, &s, input_at(cb, "a0")).unwrap();
        assert!(stream_closed(&senders[0]).await);
        assert_eq!(panel.registry.streams().len(), MAX_BINDINGS_PER_PANEL);
        panel.registry.remove(CONN);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bindings_are_capped_per_addon() {
        let registry = Arc::new(SessionRegistry::new());
        let addon = addon();
        let mut senders = Vec::new();
        let mut bound = 0;
        let mut conn = 100;
        while bound < MAX_BINDINGS_PER_ADDON {
            registry.register(conn, "user-1", false, SessionRegistry::test_org());
            let epoch = open_panel_on(&registry, conn, &addon);
            let s = UiCallStamp {
                connection_id: conn,
                org_id: crate::services::org::DEFAULT_ORG_ID.into(),
                panel_id: PANEL.into(),
                panel_epoch: epoch,
                intent: 1,
                kind: UiCallKind::Action,
                lane: ActionLane::Stream,
                supersede_key: Some(SupersedeKey::Action("search".into())),
                ticket: LaneTicket::new(),
            };
            let (cb, tx) = register_test_stream(&addon).unwrap();
            bind_llm_stream(&registry, &addon, Some(&s), input(cb, None), None).unwrap();
            senders.push(tx);
            bound += 1;
            conn += 1;
        }
        registry.register(conn, "user-2", false, SessionRegistry::test_org());
        let epoch = open_panel_on(&registry, conn, &addon);
        let s = UiCallStamp {
            connection_id: conn,
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            panel_id: PANEL.into(),
            panel_epoch: epoch,
            intent: 1,
            kind: UiCallKind::Action,
            lane: ActionLane::Stream,
            supersede_key: Some(SupersedeKey::Action("search".into())),
            ticket: LaneTicket::new(),
        };
        let (cb, tx) = register_test_stream(&addon).unwrap();
        assert_eq!(
            bind_llm_stream(&registry, &addon, Some(&s), input(cb, None), None),
            Err(AbiError::QuotaExceeded)
        );
        assert_eq!(registered_streams(&addon), 1);
        assert!(!tx.is_closed());
        assert_eq!(registry.streams().len(), MAX_BINDINGS_PER_ADDON);

        // Another addon has its own budget.
        let other = self::addon();
        let other_epoch = open_panel_on(&registry, conn, &other);
        let (other_cb, _other_tx) = register_test_stream(&other).unwrap();
        let other_stamp = UiCallStamp {
            panel_epoch: other_epoch,
            ..s.clone()
        };
        bind_llm_stream(
            &registry,
            &other,
            Some(&other_stamp),
            input(other_cb, None),
            None,
        )
        .unwrap();

        // Stopping the addon ends its bindings and nothing else.
        assert_eq!(registry.streams().end_addon(&addon), MAX_BINDINGS_PER_ADDON);
        for tx in &senders {
            assert!(stream_closed(tx).await, "a stopped addon stops generating");
        }
        assert_eq!(registry.streams().len(), 1);
        crate::addon::host_functions::llm::cleanup_addon_streams(&addon);
        for c in 100..=conn {
            registry.remove(c);
        }
    }

    // =========================================================================
    // Completion action
    // =========================================================================

    const DONE: &str = "search_done";

    /// Records every completion handed over; `DONE` stays undeclared, as a
    /// host-only completion action must.
    fn with_completion(panel: &Panel) -> Arc<Mutex<Vec<StreamCompletion>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        panel
            .registry
            .streams()
            .set_completion_runner(Arc::new(move |done| sink.lock().push(done)));
        seen
    }

    /// The completion runs right after the binding leaves the table, on the
    /// stream's own task.
    async fn wait_completed(seen: &Mutex<Vec<StreamCompletion>>) {
        for _ in 0..400 {
            if !seen.lock().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no completion ran");
    }

    fn completing(callback_id: i32, citation_sources: Option<u32>) -> UiStreamBindLlmInput {
        UiStreamBindLlmInput {
            on_complete: Some(DONE.into()),
            ..input(callback_id, citation_sources)
        }
    }

    fn completion_live(panel: &Panel) -> bool {
        panel
            .registry
            .completions()
            .is_live(crate::services::org::DEFAULT_ORG_ID, &panel.addon, "user-1", PANEL, DONE)
    }

    /// From the bind until the completion has run, its id is a host-only
    /// completion of the user's panel, which the browser cannot call.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_completion_id_stays_host_only_until_the_completion_ran() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        assert!(!completion_live(&panel));
        bind(
            &panel,
            &stamp(&panel, 40, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        assert!(completion_live(&panel), "live from the bind");
        tx.send(LlmStreamEvent::Done {
            finish_reason: Some("stop".into()),
            citations: None,
        })
        .await
        .unwrap();
        wait_completed(&seen).await;
        assert!(
            completion_live(&panel),
            "a completion waiting for its lane is still host-only"
        );
        seen.lock().clear();
        assert!(!completion_live(&panel), "released once it ran");
    }

    /// A binding ended silently runs no completion and releases its id.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_silent_end_releases_the_completion_id() {
        let panel = open_panel();
        let _seen = with_completion(&panel);
        let (cb, _tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 40, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        assert!(completion_live(&panel));
        panel.registry.streams().end_addon(&panel.addon);
        for _ in 0..400 {
            if !completion_live(&panel) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the ended binding kept its completion id");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_natural_end_runs_the_completion_with_the_filtered_text() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 40, ActionLane::Stream, "search"),
            completing(cb, Some(2)),
        )
        .unwrap();
        for chunk in ["fakt [", "7] i [1] koniec [2"] {
            tx.send(LlmStreamEvent::Chunk(chunk.into())).await.unwrap();
        }
        tx.send(LlmStreamEvent::Done {
            finish_reason: Some("length".into()),
            citations: None,
        })
        .await
        .unwrap();
        wait_unbound(&panel.registry).await;

        let last = drain(&panel.outbox).pop().unwrap();
        let done = seen.lock().clone();
        assert!(
            done[0].claim.is_some(),
            "the completion keeps its id host-only"
        );
        assert_eq!(
            done,
            vec![StreamCompletion {
                addon_id: panel.addon.clone(),
                connection_id: CONN,
                org_id: crate::services::org::DEFAULT_ORG_ID.into(),
                panel_id: PANEL.into(),
                panel_epoch: panel.epoch,
                binding_intent: 40,
                action_id: DONE.into(),
                text: "fakt  i [1] koniec [2".into(),
                finish_reason: FinishReason::Length,
                citations: None,
                claim: done[0].claim.clone(),
            }]
        );
        assert_eq!(
            done[0].text, last.0,
            "the completion gets what the panel shows"
        );
    }

    /// A search flow answered: the final patch and the completion carry the
    /// settled text (`[F2]` labels become `[n]`, a reference to no fragment is
    /// dropped) and the completion lists exactly the cited fragments with `n`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_flow_end_settles_the_text_and_completes_with_its_citations() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 12, ActionLane::Serial, "ask"),
            completing(cb, None),
        )
        .unwrap();
        for chunk in ["Stawka wynosi 12% [F", "2], a próg [F9] dotyczy [F1]."] {
            tx.send(LlmStreamEvent::Chunk(chunk.into())).await.unwrap();
        }
        let given = serde_json::json!([
            {"doc_id": "d1", "chunk_index": 0, "text": "pierwszy"},
            {"doc_id": "d2", "chunk_index": 4, "text": "drugi"},
            {"doc_id": "d3", "chunk_index": 1, "text": "trzeci"}
        ]);
        tx.send(LlmStreamEvent::Done {
            finish_reason: Some("stop".into()),
            citations: Some(given),
        })
        .await
        .unwrap();
        wait_completed(&seen).await;

        let last = drain(&panel.outbox).pop().unwrap();
        let done = seen.lock().clone();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].finish_reason, FinishReason::Stop);
        assert_eq!(done[0].text, "Stawka wynosi 12% [2], a próg dotyczy [1].");
        assert_eq!((last.0.as_str(), last.1), (done[0].text.as_str(), false));
        let cited = done[0].citations.clone().expect("search flow citations");
        let cited = cited.as_array().expect("a list");
        assert_eq!(cited.len(), 2, "only the cited fragments: {cited:?}");
        assert_eq!(cited[0]["doc_id"], "d1");
        assert_eq!(cited[0]["n"], 1);
        assert_eq!(cited[1]["doc_id"], "d2");
        assert_eq!(cited[1]["n"], 2);
    }

    /// A search flow whose answer cites nothing still reports its citations,
    /// as an empty list: the addon can tell "no source used" from "not a
    /// search flow".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_answer_citing_nothing_completes_with_an_empty_list() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 3, ActionLane::Serial, "ask"),
            completing(cb, None),
        )
        .unwrap();
        tx.send(LlmStreamEvent::Chunk("Nie wiem.".into()))
            .await
            .unwrap();
        tx.send(LlmStreamEvent::Done {
            finish_reason: Some("stop".into()),
            citations: Some(serde_json::json!([])),
        })
        .await
        .unwrap();
        wait_completed(&seen).await;
        let done = seen.lock().clone();
        assert_eq!(done[0].text, "Nie wiem.");
        assert_eq!(done[0].citations, Some(serde_json::json!([])));
    }

    /// Binds a completing stream on a fresh panel; the clock is virtual.
    fn bind_completing(panel: &Panel) -> mpsc::Sender<LlmStreamEvent> {
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            panel,
            &stamp(panel, 1, ActionLane::Serial, "ask"),
            completing(cb, None),
        )
        .unwrap();
        tx
    }

    /// Retrieval, rerank and a research agent run before the first token: a
    /// step settling every 40 s keeps the binding alive past the 60 s stall
    /// limit until the answer arrives.
    #[tokio::test(start_paused = true)]
    async fn flow_steps_before_the_first_token_keep_the_binding_alive() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let tx = bind_completing(&panel);
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_secs(40)).await;
            tx.send(LlmStreamEvent::Step).await.unwrap();
        }
        assert!(seen.lock().is_empty(), "160 s of steps, no stall");
        assert_eq!(panel.registry.streams().len(), 1);
        tx.send(LlmStreamEvent::Chunk("odpowiedź".into()))
            .await
            .unwrap();
        tx.send(LlmStreamEvent::Done {
            finish_reason: Some("stop".into()),
            citations: None,
        })
        .await
        .unwrap();
        wait_completed(&seen).await;
        let done = seen.lock().clone();
        assert_eq!(done[0].finish_reason, FinishReason::Stop);
        assert_eq!(done[0].text, "odpowiedź");
        // Steps are liveness only: no patch ever carried anything but the text.
        assert!(drain(&panel.outbox)
            .iter()
            .all(|p| p.0.is_empty() || p.0 == "odpowiedź"));
    }

    /// A hung stream - no step, no token - still ends as `stall` at 60 s.
    #[tokio::test(start_paused = true)]
    async fn a_stream_without_steps_or_tokens_stalls_at_sixty_seconds() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let _tx = bind_completing(&panel);
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert!(seen.lock().is_empty(), "no stall before 60 s");
        tokio::time::sleep(Duration::from_secs(2)).await;
        wait_completed(&seen).await;
        let done = seen.lock().clone();
        assert_eq!(done[0].finish_reason, FinishReason::Stall);
        assert_eq!(done[0].text, "");
    }

    /// Once the answer has begun only tokens are liveness: a step settling
    /// later (a block after the answer) does not hold a stuck answer open.
    #[tokio::test(start_paused = true)]
    async fn after_the_first_token_steps_no_longer_count() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let tx = bind_completing(&panel);
        tx.send(LlmStreamEvent::Chunk("początek".into()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(40)).await;
        tx.send(LlmStreamEvent::Step).await.unwrap();
        tokio::time::sleep(Duration::from_secs(25)).await;
        wait_completed(&seen).await;
        let done = seen.lock().clone();
        assert_eq!(done[0].finish_reason, FinishReason::Stall);
        assert_eq!(done[0].text, "początek");
    }

    /// The 180 s ceiling holds whatever the steps say.
    #[tokio::test(start_paused = true)]
    async fn steps_do_not_extend_the_total_limit() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let tx = bind_completing(&panel);
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(40)).await;
            let _ = tx.send(LlmStreamEvent::Step).await;
        }
        wait_completed(&seen).await;
        assert_eq!(seen.lock()[0].finish_reason, FinishReason::Deadline);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_backend_error_also_completes_with_its_reason() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        tx.send(LlmStreamEvent::Chunk("część".into()))
            .await
            .unwrap();
        tx.send(LlmStreamEvent::Error("backend down".into()))
            .await
            .unwrap();
        wait_unbound(&panel.registry).await;
        let done = seen.lock().clone();
        assert_eq!(done.len(), 1);
        assert_eq!(
            (done[0].text.as_str(), done[0].finish_reason),
            ("część", FinishReason::Error)
        );
        assert_eq!(finished_reason(Some("stop")).as_str(), "stop");
        assert_eq!(finished_reason(None), FinishReason::Stop);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_supersede_and_close_end_without_completion() {
        // Cancel.
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        let stop = stamp(&panel, 6, ActionLane::Serial, "stop");
        let cancel = UiStreamCancelInput {
            text_path: text_path(),
        };
        assert_eq!(
            cancel_stream(&panel.registry, &panel.addon, Some(&stop), &cancel),
            AbiError::Ok
        );
        assert!(stream_closed(&tx).await);

        // A newer stream call of the binding action.
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 7, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        let lanes = Arc::new(UiLanes::for_sessions(Arc::clone(&panel.registry)));
        lanes.submit(
            LaneKey {
                addon_id: panel.addon.clone(),
                user_id: "user-1".into(),
                panel_id: PANEL.into(),
            },
            LaneJob {
                connection_id: CONN,
                supersede_key: Some(SupersedeKey::Action("search".into())),
                lane: ActionLane::Stream,
                host_only: false,
                ticket: LaneTicket::new(),
                run: Box::new(|| {}),
                reject: Box::new(|_| {}),
            },
        );
        assert!(stream_closed(&tx).await);

        // Closing the panel.
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 10, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        tx.send(LlmStreamEvent::Chunk("abc".into())).await.unwrap();
        assert!(panel
            .registry
            .close_panel(CONN, &panel.addon, PANEL, panel.epoch));
        assert!(stream_closed(&tx).await);
        wait_unbound(&panel.registry).await;

        tokio::time::sleep(STREAM_FLUSH_INTERVAL * 3).await;
        assert!(
            seen.lock().is_empty(),
            "an ending the page or the addon caused runs no completion"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rebind_of_the_path_completes_the_older_binding_as_replaced() {
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let (cb_newer, tx_newer) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 8, ActionLane::Serial, "caption"),
            completing(cb, Some(1)),
        )
        .unwrap();
        for chunk in ["zdanie [", "4] i [1] dalej"] {
            tx.send(LlmStreamEvent::Chunk(chunk.into())).await.unwrap();
        }
        // The chunks must be in the task before the newer call replaces it.
        tokio::time::sleep(STREAM_FLUSH_INTERVAL * 2).await;
        drain(&panel.outbox);

        bind(
            &panel,
            &stamp(&panel, 9, ActionLane::Serial, "caption"),
            input(cb_newer, None),
        )
        .unwrap();
        assert!(
            stream_closed(&tx).await,
            "the replaced stream stops generating"
        );
        for _ in 0..400 {
            if !seen.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let done = seen.lock().clone();
        assert_eq!(
            done,
            vec![StreamCompletion {
                addon_id: panel.addon.clone(),
                connection_id: CONN,
                org_id: crate::services::org::DEFAULT_ORG_ID.into(),
                panel_id: PANEL.into(),
                panel_epoch: panel.epoch,
                binding_intent: 8,
                action_id: DONE.into(),
                text: "zdanie  i [1] dalej".into(),
                finish_reason: FinishReason::Replaced,
                citations: None,
                claim: done[0].claim.clone(),
            }]
        );
        assert_eq!(FinishReason::Replaced.as_str(), "replaced");

        // The older binding wrote nothing after the newer one took the path:
        // only the newer binding's opening patch is there.
        let after: Vec<_> = drain(&panel.outbox)
            .into_iter()
            .map(|seen| (seen.0, seen.1, seen.4))
            .collect();
        assert_eq!(after, vec![(String::new(), true, Some(9))]);
        assert_eq!(panel.registry.streams().len(), 1);
        drop(tx_newer);
        wait_unbound(&panel.registry).await;
        assert_eq!(seen.lock().len(), 1, "the newer binding has no completion");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_serial_action_binds_and_its_next_call_keeps_the_stream() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Serial, "caption"),
            input(cb, None),
        )
        .unwrap();
        let lanes = Arc::new(UiLanes::for_sessions(Arc::clone(&panel.registry)));
        let submit = |lane: ActionLane| {
            lanes.submit(
                LaneKey {
                    addon_id: panel.addon.clone(),
                    user_id: "user-1".into(),
                    panel_id: PANEL.into(),
                },
                LaneJob {
                    connection_id: CONN,
                    supersede_key: Some(SupersedeKey::Action("caption".into())),
                    lane,
                    host_only: false,
                    ticket: LaneTicket::new(),
                    run: Box::new(|| {}),
                    reject: Box::new(|_| {}),
                },
            )
        };
        submit(ActionLane::Serial);
        tokio::time::sleep(STREAM_FLUSH_INTERVAL * 2).await;
        assert!(
            !tx.is_closed(),
            "a serial call keeps every earlier call's stream"
        );
        assert_eq!(panel.registry.streams().len(), 1);

        // A `latest` call of the action supersedes like a `stream` one.
        submit(ActionLane::Latest);
        assert!(stream_closed(&tx).await);
        wait_unbound(&panel.registry).await;
        panel.registry.remove(CONN);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_end_whose_last_patch_is_refused_runs_no_completion() {
        // The race the abort cannot cover: the binding is ended while its
        // task already holds the `Done`. Ending marks the ticket first, so
        // the final patch is refused and the completion with it.
        let panel = open_panel();
        let seen = with_completion(&panel);
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 5, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        let binding_ticket = panel
            .registry
            .streams()
            .table
            .lock()
            .bindings
            .values()
            .next()
            .map(|b| Arc::clone(&b.ticket))
            .unwrap();
        binding_ticket.supersede();
        tx.send(LlmStreamEvent::Done {
            finish_reason: None,
            citations: None,
        })
        .await
        .unwrap();
        wait_unbound(&panel.registry).await;
        assert!(seen.lock().is_empty());

        // The other window: the end took the binding out of the table, but
        // the final patch still went through before its ticket was marked.
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        bind(
            &panel,
            &stamp(&panel, 6, ActionLane::Stream, "search"),
            completing(cb, None),
        )
        .unwrap();
        let ended = {
            let mut table = panel.registry.streams().table.lock();
            let id = *table.bindings.keys().next().unwrap();
            table.bindings.remove(&id).unwrap()
        };
        tx.send(LlmStreamEvent::Done {
            finish_reason: None,
            citations: None,
        })
        .await
        .unwrap();
        assert!(stream_closed(&tx).await);
        tokio::time::sleep(STREAM_FLUSH_INTERVAL * 2).await;
        assert!(seen.lock().is_empty());
        drop(ended);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_declared_or_malformed_completion_action_refuses_the_bind() {
        let panel = open_panel();
        let (cb, tx) = register_test_stream(&panel.addon).unwrap();
        let s = stamp(&panel, 5, ActionLane::Stream, "search");
        let with = |id: &str| UiStreamBindLlmInput {
            on_complete: Some(id.into()),
            ..input(cb, None)
        };
        for id in ["", "__panel_epoch", "a b", "zażółć", &"a".repeat(129)] {
            assert_eq!(
                bind(&panel, &s, with(id)),
                Err(AbiError::Operation),
                "{id:?}"
            );
        }
        // The browser may call a declared action with any params, so the
        // completion must never share its id.
        panel
            .registry
            .get(CONN)
            .unwrap()
            .lock()
            .extend_declared_actions(
                &panel.addon,
                PANEL,
                HashMap::from([(DONE.to_owned(), ActionLane::Serial)]),
            );
        assert_eq!(
            bind(&panel, &s, completing(cb, None)),
            Err(AbiError::Operation)
        );
        assert_eq!(
            registered_streams(&panel.addon),
            1,
            "the stream stays with the addon"
        );
        assert!(!tx.is_closed());
        assert!(panel.registry.streams().is_empty());
        assert!(drain(&panel.outbox).is_empty());
        crate::addon::host_functions::llm::cleanup_addon_streams(&panel.addon);
    }

    // =========================================================================
    // Citation filter
    // =========================================================================

    #[test]
    fn citation_strip_removes_out_of_range_markers_only() {
        assert_eq!(
            strip_out_of_range_citations("fakt [2], plotka [5] i [0].", 4),
            "fakt [2], plotka  i ."
        );
        assert_eq!(
            strip_out_of_range_citations("[abc] [ [1] [99999999999999999999]", 4),
            "[abc] [ [1] "
        );
        assert_eq!(strip_out_of_range_citations("żółć [7]!", 4), "żółć !");
    }

    #[test]
    fn citation_filter_handles_marker_split_across_chunks() {
        let mut f = CitationFilter::new(4);
        let mut out = f.push("odpowiedź [");
        assert_eq!(out, "odpowiedź ");
        out.push_str(&f.push("7] dalej [1]"));
        out.push_str(&f.finish());
        assert_eq!(out, "odpowiedź  dalej [1]");

        let mut f = CitationFilter::new(4);
        let mut out = f.push("[1");
        out.push_str(&f.push("]"));
        out.push_str(&f.finish());
        assert_eq!(out, "[1]");
    }

    #[test]
    fn citation_filter_flushes_dangling_tail_verbatim() {
        let mut f = CitationFilter::new(4);
        let mut out = f.push("koniec [2");
        assert_eq!(out, "koniec ");
        out.push_str(&f.finish());
        assert_eq!(out, "koniec [2");
        assert_eq!(f.finish(), "");
    }

    #[test]
    fn citation_filter_holds_a_long_marker_split_across_chunks() {
        let mut f = CitationFilter::new(3);
        let mut out = f.push("tekst [1234");
        assert_eq!(out, "tekst ");
        out.push_str(&f.push("] dalej [2"));
        out.push_str(&f.push("]"));
        out.push_str(&f.finish());
        assert_eq!(out, "tekst  dalej [2]");

        // The longest marker the parser accepts is still held whole.
        let mut f = CitationFilter::new(3);
        let mut out = f.push(&format!("a [{}", "9".repeat(MAX_CITATION_DIGITS)));
        out.push_str(&f.push("] b"));
        out.push_str(&f.finish());
        assert_eq!(out, "a  b");

        // One digit more is prose, whole or split.
        let long = format!("[{}]", "9".repeat(MAX_CITATION_DIGITS + 1));
        assert_eq!(strip_out_of_range_citations(&long, 3), long);
        let mut f = CitationFilter::new(3);
        let mut out = f.push(&long[..long.len() - 1]);
        out.push_str(&f.push("]"));
        out.push_str(&f.finish());
        assert_eq!(out, long);
    }

    #[test]
    fn citation_filter_passes_long_bracket_runs_through() {
        let mut f = CitationFilter::new(4);
        let mut out = f.push("wzór [12345");
        out.push_str(&f.finish());
        assert_eq!(out, "wzór [12345");
    }
}
