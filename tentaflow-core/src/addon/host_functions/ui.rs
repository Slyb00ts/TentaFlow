// =============================================================================
// File: addon/host_functions/ui.rs
// UI host functions - CBOR-based UI channel, Core-driven panel streams and
// notifications. A UI message from an addon is validated once (component
// trees through the spec walk, local action capabilities, collection deltas),
// then adapted per recipient connection (epoch, host-assigned state
// revisions, collection continuity, the addon's i18n table) and queued on
// that connection's ordered UI outbox.
// =============================================================================

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use tracing::debug;

use super::abi_helpers::{enforce_payload_size, PayloadKind};
use super::cbor_io::read_input_cbor;
use super::{
    audit_log, check_permission, get_memory, read_guest_bytes, read_guest_string, AddonState,
    WasmCaller, ABI_ERR_OPERATION, ABI_ERR_PERMISSION, ABI_OK,
};
use crate::addon::errors::AbiError;
use crate::addon::i18n_tables::FALLBACK_LOCALE;
use crate::addon::permissions::{
    approved_local_capabilities, approved_local_kinds, LocalActionKind,
};
use crate::addon::ui_session::{
    session_sees_addon, BackgroundBasis, CallId, ClosedPanel, CollectionRefusal, CollectionStep,
    CompletionMark, DeltaSource, EnqueueOutcome, OutboxItem, SessionRegistry, SessionState,
    UiCallKind, UiCallStamp, UiConnection, COLLECTION_GAP,
};
use tentaflow_sdk_spec::protocol::ui::bind::{PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::collection::{
    CollectionDelta, CollectionDeltaError, COLLECTION_CHUNK_TARGET_BYTES,
};
use tentaflow_sdk_spec::protocol::ui::command::Command;
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, Handler};
use tentaflow_sdk_spec::protocol::ui::panel::{I18nTable, PanelShell};
use tentaflow_sdk_spec::protocol::ui::slot::{SlotDefault, SlotOwner};
use tentaflow_sdk_spec::protocol::ui::walk::{
    check_client_declarations, validate_shell_tree, validate_tree, walk_component, walk_shell, Site,
    TreeError, TreeReport, TreeScope, TreeVisitor, WalkContext, WalkError,
};
use tentaflow_sdk_spec::NotifyLevel;
use tentaflow_sdk_spec::{
    validate_canonical, UiPayload, UiStreamBindLlmInput, UiStreamCancelInput,
};

// Thread-local reusable buffer for guest CBOR bytes. Avoids a fresh heap
// allocation + deallocation on every ui_render_cbor call.  The buffer grows
// to high-water-mark and stays allocated across calls on the same thread.
thread_local! {
    static CBOR_BUF: RefCell<Vec<u8>> = RefCell::new(Vec::with_capacity(4096));
}

/// Credits granted back to a session once half of the window is used.
const UI_CREDIT_GRANT: u32 = 256;

/// Users one background message may name as its audience.
pub const UI_AUDIENCE_MAX: usize = 256;

/// Encoded size of an audience list (256 ids of a UUID's length fit easily).
const UI_AUDIENCE_MAX_BYTES: usize = 64 * 1024;

/// Commands one message may carry (§9 `max_commands_per_message`).
const MAX_COMMANDS_PER_MESSAGE: usize = 32;

/// Encoded size of one UI message Core queues for a browser. The outbox wraps
/// it in an `Envelope` and the transport in its own frame, and the whole must
/// fit one binary WebSocket frame (1 MiB); 16 KiB is left for both wrappers.
/// A shell is measured after Core put the addon's i18n table into it.
pub(crate) const UI_MESSAGE_MAX_BYTES: usize = 1024 * 1024 - 16 * 1024;

/// Refusal of a shell (or a batch carrying one) that, with the addon's i18n
/// table Core put into it, no longer fits [`UI_MESSAGE_MAX_BYTES`].
const SHELL_TOO_LARGE: &str = "panel_shell_too_large";

/// Refusal of a shell whose panel epoch is no longer opening when the shell
/// commits (the panel closed or was opened again meanwhile).
const STALE_EPOCH: &str = "stale_epoch";

// =============================================================================
// ui_render_cbor / ui_render_cbor_to_v1 - CBOR UI payload from addon guest
// =============================================================================

/// Host function: receives CBOR-encoded UI payload from addon.
///
/// ABI:
/// - cbor_ptr/cbor_len: CBOR bytes encoding a UiPayload message
/// - Returns: ABI_OK or error code. `ABI_ERR_OPERATION` also tells a call that
///   was superseded (a newer call of the same action replaced it) to stop.
pub fn ui_render_cbor(caller: WasmCaller<'_, AddonState>, cbor_ptr: i32, cbor_len: i32) -> i32 {
    render(caller, cbor_ptr, cbor_len, None)
}

/// Host function: `ui_render_cbor` for work that answers no browser call (a
/// tick, an event, a background job), delivered to the named users instead
/// of the instance's background user. Core intersects the audience with the
/// connections that have the panel open and whose user may see the addon;
/// there is never a broadcast.
///
/// ABI:
/// - cbor_ptr/cbor_len: CBOR bytes encoding a UiPayload message
/// - audience_ptr/audience_len: canonical CBOR array of user ids
///   (1..=`UI_AUDIENCE_MAX`)
/// - Returns: ABI_OK or error code; `ABI_ERR_OPERATION` for a malformed
///   audience or a call made on behalf of a browser request (it answers that
///   connection only).
pub fn ui_render_cbor_to_v1(
    mut caller: WasmCaller<'_, AddonState>,
    cbor_ptr: i32,
    cbor_len: i32,
    audience_ptr: i32,
    audience_len: i32,
) -> i32 {
    // An addon without "ui" learns nothing about its audience bytes: the
    // permission is checked before they are read or decoded.
    if !check_permission(caller.data(), "ui", None) {
        audit_log(
            caller.data(),
            "ui.render_cbor",
            Some("ui"),
            None,
            "denied",
            Some("permission"),
        );
        return ABI_ERR_PERMISSION;
    }
    let Some(memory) = get_memory(&mut caller) else {
        return ABI_ERR_OPERATION;
    };
    if audience_len < 0 || audience_len as usize > UI_AUDIENCE_MAX_BYTES {
        audit_log(
            caller.data(),
            "ui.render_cbor",
            Some("ui"),
            None,
            "denied",
            Some("audience_too_large"),
        );
        return ABI_ERR_OPERATION;
    }
    let Some(bytes) = read_guest_bytes(&memory, &caller, audience_ptr, audience_len) else {
        return ABI_ERR_OPERATION;
    };
    let audience = match decode_audience(bytes) {
        Ok(audience) => audience,
        Err(kind) => {
            audit_log(
                caller.data(),
                "ui.render_cbor",
                Some("ui"),
                None,
                "denied",
                Some(kind),
            );
            return ABI_ERR_OPERATION;
        }
    };
    render(caller, cbor_ptr, cbor_len, Some(audience))
}

fn read_call_panel<T>(
    state: &AddonState,
    read: impl FnOnce(&crate::addon::ui_session::PanelOwnership) -> Option<T>,
) -> Option<T> {
    let stamp = state.call_provenance.ui.as_ref()?;
    let user = state.user_id.as_ref()?;
    let connection = crate::addon::ui_session::global_registry()?
        .get(stamp.connection_id)
        .filter(|c| c.belongs_to(user, &stamp.org_id))?;
    let session = connection.lock();
    read(
        session
            .panel_at_epoch(&state.addon_id, &stamp.panel_id, stamp.panel_epoch)
            .ok()?,
    )
}

fn collection_origin(state: &AddonState) -> Result<Option<u64>, AbiError> {
    let Some(decl) = &state.manifest.collab_store else {
        return Ok(None);
    };
    let org = crate::addon::worker_org(state.org_id.as_deref());
    let route =
        super::sql::central_storage_target(state, org, &state.addon_id, &decl.parent_table, "")?;
    let peer = route.as_ref().map(|(id, _)| id.as_str());
    super::sql::bind_collection_store(state, peer).map(Some)
}

pub fn ui_collection_cursor(
    mut caller: WasmCaller<'_, AddonState>,
    id_ptr: i32,
    id_len: i32,
    out_ptr: i32,
) -> i32 {
    use tentaflow_sdk_spec::protocol::ui::collection::{is_valid_collection_id, COLLECTION_ID_MAX_LEN};
    if !check_permission(caller.data(), "ui", None) {
        return AbiError::Permission.as_i32();
    }
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    if id_len as usize > COLLECTION_ID_MAX_LEN {
        return AbiError::Operation.as_i32();
    }
    let Some(id) =
        read_guest_string(&memory, &caller, id_ptr, id_len).filter(|id| is_valid_collection_id(id))
    else {
        return AbiError::Operation.as_i32();
    };
    let origin = match collection_origin(caller.data()) {
        Ok(origin) => origin,
        Err(error) => return error.as_i32(),
    };
    let Some((seq, _)) = read_call_panel(caller.data(), |panel| panel.resume_cursor(id, origin))
    else {
        return AbiError::NotFound.as_i32();
    };
    if super::write_guest_bytes(&memory, &mut caller, out_ptr, 8, &seq.to_le_bytes()) != 8 {
        return AbiError::Operation.as_i32();
    }
    AbiError::Ok.as_i32()
}

pub fn call_context_v1(
    mut caller: WasmCaller<'_, AddonState>,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    use tentaflow_sdk_spec::protocol::ui::client_abi::{CallContext, CallContextKind};
    let Some(memory) = get_memory(&mut caller) else {
        return ABI_ERR_OPERATION;
    };
    let state = caller.data();
    let (Some(stamp), Some(user_id)) = (&state.call_provenance.ui, &state.user_id) else {
        return ABI_ERR_OPERATION;
    };
    let locale = read_call_panel(state, |panel| panel.locale.clone());
    let context = CallContext {
        user_id: user_id.clone(),
        panel_id: stamp.panel_id.clone(),
        panel_epoch: stamp.panel_epoch,
        locale,
        kind: match stamp.kind {
            UiCallKind::Action => CallContextKind::Action,
            UiCallKind::ServerCall => CallContextKind::ServerCall,
            UiCallKind::AuthReplay => CallContextKind::AuthReplay,
            UiCallKind::PanelOpen => CallContextKind::PanelOpen,
            UiCallKind::Background => CallContextKind::Job,
            UiCallKind::StreamCompletion => CallContextKind::Completion,
        },
    };
    super::cbor_io::write_cbor_capped(
        &memory,
        &mut caller,
        &context,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// Audience of `ui_render_cbor_to_v1`: a canonical CBOR array of 1..=256
/// non-empty user ids.
fn decode_audience(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    validate_canonical(bytes).map_err(|_| "malformed_audience")?;
    let audience: Vec<String> = minicbor::decode(bytes).map_err(|_| "malformed_audience")?;
    if audience.is_empty() || audience.len() > UI_AUDIENCE_MAX {
        return Err("audience_size");
    }
    if audience.iter().any(String::is_empty) {
        return Err("malformed_audience");
    }
    Ok(audience)
}

fn render(
    mut caller: WasmCaller<'_, AddonState>,
    cbor_ptr: i32,
    cbor_len: i32,
    audience: Option<Vec<String>>,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return ABI_ERR_OPERATION,
    };

    // Size check before copying - avoids allocation for oversized payloads.
    let payload_len = cbor_len as usize;
    if enforce_payload_size(payload_len, PayloadKind::UiRender).is_err() {
        audit_log(
            caller.data(),
            "ui.render_cbor",
            Some("ui"),
            None,
            "denied",
            Some("payload too large"),
        );
        return ABI_ERR_OPERATION;
    }

    // Copy guest bytes into a thread-local reusable buffer.  The buffer
    // grows to high-water-mark and stays allocated across calls on the
    // same thread, eliminating per-call alloc/dealloc overhead.
    let cbor_bytes: Vec<u8> = match CBOR_BUF.with(|cell| {
        let guest_slice = read_guest_bytes(&memory, &caller, cbor_ptr, cbor_len)?;
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend_from_slice(guest_slice);
        Some(buf.clone())
    }) {
        Some(v) => v,
        None => return ABI_ERR_OPERATION,
    };

    if !check_permission(caller.data(), "ui", None) {
        audit_log(
            caller.data(),
            "ui.render_cbor",
            Some("ui"),
            None,
            "denied",
            None,
        );
        return ABI_ERR_PERMISSION;
    }

    // Validate canonical CBOR encoding (RFC 8949 Core Deterministic).
    if let Err(e) = validate_canonical(&cbor_bytes) {
        tracing::warn!(
            addon = %caller.data().addon_id,
            bytes = cbor_bytes.len(),
            error = %e,
            "ui_render_cbor: canonical CBOR validation failed"
        );
        audit_log(
            caller.data(),
            "ui.render_cbor",
            Some("ui"),
            None,
            "denied",
            Some("malformed_cbor"),
        );
        return ABI_ERR_OPERATION;
    }

    let mut payload: UiPayload = match minicbor::decode(&cbor_bytes) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(
                addon = %caller.data().addon_id,
                bytes = cbor_bytes.len(),
                error = %e,
                "ui_render_cbor: UI payload does not decode"
            );
            audit_log(
                caller.data(),
                "ui.render_cbor",
                Some("ui"),
                None,
                "denied",
                Some("malformed_ui_payload"),
            );
            return ABI_ERR_OPERATION;
        }
    };
    if collection_deltas(&payload).next().is_some() {
        let origin = match collection_origin(caller.data()) {
            Ok(origin) => origin,
            Err(AbiError::Permission) => return ABI_ERR_PERMISSION,
            Err(_) => return ABI_ERR_OPERATION,
        };
        // A guest cannot select a different source to bypass continuity.
        let stamp = |payload: &mut UiPayload| {
            if let UiPayload::CollectionDelta(delta) = payload {
                delta.origin = origin;
            }
        };
        if let UiPayload::Batch(batch) = &mut payload {
            for member in &mut batch.members {
                stamp(&mut member.body);
            }
        } else {
            stamp(&mut payload);
        }
    }
    let tag = payload.tag();

    let addon_id = caller.data().addon_id.clone();
    let source_user = caller.data().user_id.clone();
    let stamp = caller.data().call_provenance.ui.clone();
    let started_at = caller.data().call_provenance.started_at;
    let call = caller.data().call_provenance.call;
    let observe_projects = stamp
        .as_ref()
        .is_some_and(|s| s.kind == UiCallKind::PanelOpen)
        && crate::addon::knowledge::directory::requested(&payload);

    let Some(registry) = crate::addon::ui_session::global_registry() else {
        // A headless storage authority can still have remote panels.
        if let (None, Some(users)) = (&stamp, &audience) {
            crate::collab::authority::panel::rendered(
                crate::addon::worker_org(caller.data().org_id.as_deref()),
                &addon_id,
                users,
                &payload,
            );
        }
        return ABI_OK;
    };
    let db = caller.data().db.clone();
    let allowed = || approved_local_capabilities(&addon_id);
    let i18n = |locale: &str| crate::addon::i18n::addon_i18n_in(&db, &addon_id, locale);
    let visible_to =
        |user_id: &str, is_admin: bool| session_sees_addon(&db, &addon_id, user_id, is_admin);
    let client = carries_shell(&payload)
        .then(|| {
            crate::addon::bundled::panel_client(
                &db,
                &addon_id,
                caller.data().call_provenance.code_generation,
                crate::addon::bundled::local_packages(),
            )
        })
        .flatten();
    let policy = RoutePolicy {
        org_id: crate::addon::worker_org(caller.data().org_id.as_deref()),
        client: client.as_ref(),
        allowed_local_actions: &allowed,
        audience: audience.as_deref(),
        i18n: &i18n,
        visible_to: &visible_to,
    };
    let delivered = match route_ui_payload(
        registry,
        &addon_id,
        source_user.as_deref(),
        stamp.as_ref(),
        started_at,
        call,
        payload,
        &policy,
    ) {
        Ok(n) => n,
        Err(RouteError::Superseded) => {
            audit_log(
                caller.data(),
                "ui.render_cbor",
                Some("ui"),
                None,
                "denied",
                Some("superseded"),
            );
            return ABI_ERR_OPERATION;
        }
        Err(RouteError::Rejected(kind)) => {
            // Only the kind and the size: the refused message may carry a URL,
            // a file name or text the user typed.
            tracing::warn!(
                addon = %addon_id,
                tag = tag.as_u16(),
                bytes = cbor_bytes.len(),
                reason = kind,
                "ui_render_cbor: rejected"
            );
            audit_log(
                caller.data(),
                "ui.render_cbor",
                Some("ui"),
                None,
                "denied",
                Some(&format!(
                    "{kind} tag=0x{:04x} bytes={}",
                    tag.as_u16(),
                    cbor_bytes.len()
                )),
            );
            return ABI_ERR_OPERATION;
        }
    };

    if observe_projects && delivered != 0 {
        crate::addon::knowledge::directory::observe(caller.data());
    }

    debug!(
        addon = %addon_id,
        tag = tag.as_u16(),
        bytes = cbor_bytes.len(),
        delivered,
        "ui_render_cbor"
    );

    // The bus event is a header only: the ring buffer keeps the last 4096
    // events and wildcard subscribers receive every event, so screen bytes
    // (note text, search results) must never ride on it.
    caller
        .data()
        .event_bus
        .publish(crate::addon::event_bus::Event {
            org_id: crate::addon::worker_org(caller.data().org_id.as_deref()).to_owned(),
            event_type: "ui.cbor_message".into(),
            source_addon: Some(addon_id),
            source_user,
            payload: serde_json::json!({
                "tag": tag.as_u16(),
                "bytes": cbor_bytes.len(),
                "recipients": delivered,
            }),
            timestamp: chrono::Utc::now(),
        });

    ABI_OK
}

// =============================================================================
// ui_stream_bind_llm_v1 / ui_stream_cancel_v1 - Core-driven panel streams
// =============================================================================

/// Host function: hands the addon's LLM stream to Core, which writes it into
/// the calling panel's state (`text_path` = text so far, `flag_path` = true
/// while streaming, false at the end) so the action can return at once.
///
/// ABI: `(in_ptr, in_len) -> i32`, input CBOR `UiStreamBindLlmInput`.
/// Returns `AbiError`: 0 ok; `Permission` without "ui" + "llm" or for a
/// reserved path; `Operation` outside a browser action (any lane), for a
/// superseded call, a closed panel, bad input or an `on_complete` id that is
/// malformed or a declared action; `StreamNotFound` for a
/// callback id the calling addon does not own; `Conflict` for paths inside
/// each other or a stream being pulled right now; `QuotaExceeded` when the
/// addon or the panel already has the most live bindings it may have (the
/// stream then stays with the addon).
pub fn ui_stream_bind_llm_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: UiStreamBindLlmInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "ui", None) || !check_permission(state, "llm", None) {
        audit_log(
            state,
            "ui.stream_bind_llm",
            Some("ui"),
            None,
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }
    let Some(registry) = crate::addon::ui_session::global_registry() else {
        return AbiError::Operation.as_i32();
    };
    let callback_id = input.callback_id;
    match crate::addon::ui_stream::bind_llm_stream(
        registry,
        &state.addon_id,
        state.call_provenance.ui.as_ref(),
        input,
        state.rate_limiter.clone(),
    ) {
        Ok(()) => {
            audit_log(
                state,
                "ui.stream_bind_llm",
                Some("ui"),
                Some(&callback_id.to_string()),
                "ok",
                None,
            );
            AbiError::Ok.as_i32()
        }
        Err(e) => {
            audit_log(
                state,
                "ui.stream_bind_llm",
                Some("ui"),
                Some(&callback_id.to_string()),
                "denied",
                Some(e.description()),
            );
            e.as_i32()
        }
    }
}

/// Host function: ends the binding writing `text_path` on the calling
/// connection's panel. The stream stops and Core sends nothing more for it;
/// the call that cancels sets the panel state it wants.
///
/// ABI: `(in_ptr, in_len) -> i32`, input CBOR `UiStreamCancelInput`.
/// Returns `AbiError`: 0 ok; `Permission` without "ui"; `Operation` for a
/// call that paints no panel; `StreamNotFound` when no binding writes there.
pub fn ui_stream_cancel_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: UiStreamCancelInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "ui", None) {
        audit_log(state, "ui.stream_cancel", Some("ui"), None, "denied", None);
        return AbiError::Permission.as_i32();
    }
    let Some(registry) = crate::addon::ui_session::global_registry() else {
        return AbiError::StreamNotFound.as_i32();
    };
    cancel_stream(
        registry,
        &state.addon_id,
        state.call_provenance.ui.as_ref(),
        &input,
    )
    .as_i32()
}

/// `ui_stream_cancel_v1` past the ABI: a binding is addressed by the calling
/// connection, its panel instance and the text path.
pub(crate) fn cancel_stream(
    registry: &SessionRegistry,
    addon_id: &str,
    stamp: Option<&UiCallStamp>,
    input: &UiStreamCancelInput,
) -> AbiError {
    let Some(stamp) = stamp else {
        return AbiError::Operation;
    };
    match registry.streams().end_path(
        stamp.connection_id,
        addon_id,
        stamp.panel_epoch,
        &input.text_path,
    ) {
        0 => AbiError::StreamNotFound,
        _ => AbiError::Ok,
    }
}

// =============================================================================
// Routing - which connections get a UI message, and in what form
// =============================================================================

/// Why a UI message from an addon reached no browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RouteError {
    /// The call was superseded by a newer call of the same action.
    Superseded,
    /// The message is invalid for its target (closed panel, stale epoch,
    /// undeclared slot, a tag addons may not send, a full queue, ...). A
    /// stable kind only: logs and audit rows must not carry what the message
    /// held.
    Rejected(&'static str),
}

/// A refusal of one message for one recipient (see `RouteError::Rejected`).
type Reject = &'static str;

/// What routing needs to know about the sending addon beyond the message.
#[derive(Clone, Copy)]
pub(crate) struct RoutePolicy<'a> {
    /// The worker's organization for deliveries without a UI stamp.
    pub org_id: &'a str,
    /// Local action kinds the addon may use (its manifest declaration
    /// narrowed by the administrator's approvals). Asked once per message,
    /// and only when the message uses a local action.
    pub allowed_local_actions: &'a dyn Fn() -> HashSet<LocalActionKind>,
    /// Users a background message is meant for, instead of the instance's
    /// background user. Only for calls that answer no browser request.
    pub audience: Option<&'a [String]>,
    /// The addon package's i18n table for a locale, the loader falling back
    /// to English.
    pub i18n: &'a dyn Fn(&str) -> Option<I18nTable>,
    pub client: Option<
        &'a Result<
            tentaflow_sdk_spec::protocol::ui::panel::ClientModuleRef,
            tentaflow_sdk_spec::protocol::ui::panel::ClientUnavailable,
        >,
    >,
    /// Whether a user (with an admin session or not) may see the addon,
    /// checked for every audience member that has the panel open - the
    /// predicate `PanelOpen` uses (`ui_session::session_sees_addon`).
    pub visible_to: &'a dyn Fn(&str, bool) -> bool,
}

/// What an addon without a `[local_capabilities]` declaration and without
/// approvals may use.
fn default_local_actions() -> HashSet<LocalActionKind> {
    approved_local_kinds(None, |_| false)
}

fn no_i18n(_locale: &str) -> Option<I18nTable> {
    None
}

fn nobody(_user_id: &str, _is_admin: bool) -> bool {
    false
}

impl Default for RoutePolicy<'static> {
    /// Messages Core writes into a panel itself (a bound stream's state):
    /// no approvals beyond the defaults, no texts, no audience.
    fn default() -> Self {
        Self {
            org_id: crate::services::org::DEFAULT_ORG_ID,
            allowed_local_actions: &default_local_actions,
            audience: None,
            i18n: &no_i18n,
            visible_to: &nobody,
            client: None,
        }
    }
}

/// How the panel epoch of a message is checked for one recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EpochMode {
    /// The call answers a request of this connection and was given its
    /// epoch: a different epoch means the panel was reopened meanwhile.
    Strict,
    /// Background work cannot know each tab's epoch: it takes the epoch the
    /// panel has on the recipient.
    Current,
}

/// Routes one addon UI message.
///
/// The message is validated once (`inspect`): component trees through the
/// spec walk, local action kinds against the defaults and the addon's
/// approvals, collection deltas by shape and size. Then:
/// - A call stamped by an action or panel open goes to the stamp's connection
///   only, stamped with the request's intent (`correlation_id` and
///   `basis_seq`). Background work started by such a call (a bound stream)
///   and the completion action of that stream go there too, with the stamp's
///   intent as basis and no correlation. Such a call may not name an
///   audience.
/// - Any other call goes to the connections that have the panel open of the
///   audience members who may see the addon, or without an audience of the
///   call's user, each with the last intent it had completed when the call
///   started (`started_at`) as basis; a connection whose history no longer
///   reaches that far is skipped. No user and no audience, or no recipient,
///   delivers nothing - a UI message is never broadcast.
///
/// Per recipient, under its session lock, the message is checked against the
/// panel, the epoch checked or adopted, state revisions assigned (`base =
/// current`, `new = current + 1`) whatever revision values the addon sent,
/// collection deltas held to what the connection already has, and a shell
/// given the addon's texts in the panel's locale. Returns the number of
/// connections the message was queued for. `call` is the sender: a collection
/// reset in chunks is continued by that call alone, and the deltas of every
/// other one follow it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn route_ui_payload(
    registry: &SessionRegistry,
    addon_id: &str,
    user_id: Option<&str>,
    stamp: Option<&UiCallStamp>,
    started_at: CompletionMark,
    call: CallId,
    payload: UiPayload,
    policy: &RoutePolicy<'_>,
) -> Result<usize, RouteError> {
    if stamp.is_some_and(|s| s.ticket.is_superseded()) {
        return Err(RouteError::Superseded);
    }
    if !addon_may_send(&payload) {
        return Err(RouteError::Rejected("host_only_tag"));
    }
    if policy.audience.is_some() && stamp.is_some() {
        return Err(RouteError::Rejected("audience_on_ui_call"));
    }
    let members = inspect(&payload, policy).map_err(RouteError::Rejected)?;
    if let Some(users) = policy.audience {
        crate::collab::authority::panel::rendered(policy.org_id, addon_id, users, &payload);
    }
    let mut released = Vec::new();
    let source = DeltaSource::live(call);
    if collection_deltas(&payload).any(|d| d.reset && !d.final_chunk) {
        registry.note_chunked_reset(call);
    }

    if let Some(stamp) = stamp {
        let connection = registry
            .get(stamp.connection_id)
            .ok_or(RouteError::Rejected("connection_closed"))?;
        let (correlation, basis) = match stamp.kind {
            UiCallKind::AuthReplay => return Err(RouteError::Rejected("replay_render")),
            UiCallKind::Action | UiCallKind::ServerCall | UiCallKind::PanelOpen => (Some(stamp.intent), Some(stamp.intent)),
            // Continues the call that started it, or runs on its behalf when
            // its stream ended: no request to answer, but the same panel
            // instance and a basis the host chose.
            UiCallKind::Background | UiCallKind::StreamCompletion => (None, Some(stamp.intent)),
        };
        let mut texts = HashMap::new();
        preload_texts(&connection, addon_id, &payload, policy, &mut texts);
        let lookup = |locale: &str| cached_text(&texts, policy, locale);
        let recipient = RoutePolicy {
            i18n: &lookup,
            ..*policy
        };
        let outcome = {
            let mut state = connection.lock();
            deliver(
                &mut state,
                addon_id,
                payload,
                &members,
                &recipient,
                EpochMode::Strict,
                correlation,
                basis,
                source,
                &mut released,
            )
        };
        registry.release_closed(released);
        return match outcome.map_err(RouteError::Rejected)? {
            None => Ok(0),
            Some(EnqueueOutcome::Queued) => Ok(1),
            Some(EnqueueOutcome::Closed) => Err(RouteError::Rejected("connection_closed")),
            Some(EnqueueOutcome::Overflowed(closed)) => {
                registry.release_closed(closed);
                Err(RouteError::Rejected("queue_overflow"))
            }
        };
    }

    let panel_id = payload_panel_id(&payload);
    let recipients = match (policy.audience, user_id) {
        (Some(audience), _) => audience_connections(registry, addon_id, panel_id, audience, policy),
        (None, Some(user_id)) => {
            registry.connections_with_panel(&[user_id], policy.org_id, addon_id, panel_id)
        }
        (None, None) => return Ok(0),
    };
    let mut delivered = 0;
    let mut payload = Some(payload);
    let last = recipients.len();
    // Each locale's table is loaded once per message, outside every lock.
    let mut texts = HashMap::new();
    for (index, connection) in recipients.into_iter().enumerate() {
        let message = if index + 1 == last {
            payload.take()
        } else {
            payload.clone()
        };
        let Some(message) = message else { break };
        preload_texts(&connection, addon_id, &message, policy, &mut texts);
        let lookup = |locale: &str| cached_text(&texts, policy, locale);
        let recipient = RoutePolicy {
            i18n: &lookup,
            ..*policy
        };
        let mut state = connection.lock();
        let basis = match state.basis_at(started_at) {
            BackgroundBasis::Known(basis) => basis,
            BackgroundBasis::Expired => {
                debug!(
                    addon = %addon_id,
                    connection = connection.connection_id,
                    "ui message skipped for one recipient: older than its completion history"
                );
                continue;
            }
        };
        match deliver(
            &mut state,
            addon_id,
            message,
            &members,
            &recipient,
            EpochMode::Current,
            None,
            basis,
            source,
            &mut released,
        ) {
            Ok(Some(EnqueueOutcome::Queued)) => delivered += 1,
            Ok(Some(EnqueueOutcome::Overflowed(closed))) => released.extend(closed),
            Ok(Some(EnqueueOutcome::Closed) | None) => {}
            // One tab refusing the message (it reopened the panel, or the
            // addon has not rendered its shell there yet) must not keep it
            // from the others.
            Err(reason) => debug!(
                addon = %addon_id,
                connection = connection.connection_id,
                reason,
                "ui message skipped for one recipient"
            ),
        }
    }
    registry.release_closed(released);
    Ok(delivered)
}

/// The collection deltas of a message, batch members included.
fn collection_deltas(payload: &UiPayload) -> impl Iterator<Item = &CollectionDelta> {
    let members = match payload {
        UiPayload::Batch(batch) => batch.members.as_slice(),
        _ => &[],
    };
    std::iter::once(payload)
        .chain(members.iter().map(|m| &m.body))
        .filter_map(|p| match p {
            UiPayload::CollectionDelta(delta) => Some(delta),
            _ => None,
        })
}

/// Panels a message sends a shell for (a batch may carry several).
fn shell_panel_ids(payload: &UiPayload) -> Vec<&str> {
    match payload {
        UiPayload::PanelShell(shell) => vec![shell.panel_id.as_str()],
        UiPayload::Batch(batch) => batch
            .members
            .iter()
            .filter_map(|m| match &m.body {
                UiPayload::PanelShell(shell) => Some(shell.panel_id.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The locale a shell for `panel_id` gets on this session: the one its
/// `PanelOpen` recorded, else the fallback.
fn panel_text_locale(state: &SessionState, addon_id: &str, panel_id: &str) -> String {
    state
        .get_panel(addon_id, panel_id)
        .and_then(|o| o.locale.clone())
        .unwrap_or_else(|| FALLBACK_LOCALE.to_owned())
}

/// Loads, outside the session lock, the i18n tables the message's shells
/// will need on `connection` and that `texts` does not hold yet. Reading a
/// package file under the lock would stall every other message of the tab.
fn preload_texts(
    connection: &UiConnection,
    addon_id: &str,
    payload: &UiPayload,
    policy: &RoutePolicy<'_>,
    texts: &mut HashMap<String, Option<I18nTable>>,
) {
    let panels = shell_panel_ids(payload);
    if panels.is_empty() {
        return;
    }
    let locales: BTreeSet<String> = {
        let state = connection.lock();
        panels
            .iter()
            .map(|panel| panel_text_locale(&state, addon_id, panel))
            .collect()
    };
    for locale in locales {
        if let std::collections::hash_map::Entry::Vacant(slot) = texts.entry(locale) {
            let table = (policy.i18n)(slot.key());
            slot.insert(table);
        }
    }
}

/// A preloaded table; a locale set between the preload and the lock (a
/// racing reopen) is loaded now.
fn cached_text(
    texts: &HashMap<String, Option<I18nTable>>,
    policy: &RoutePolicy<'_>,
    locale: &str,
) -> Option<I18nTable> {
    match texts.get(locale) {
        Some(table) => table.clone(),
        None => (policy.i18n)(locale),
    }
}

/// Connections of the audience that have the panel open and whose session
/// may see the addon (checked once per user and role).
fn audience_connections(
    registry: &SessionRegistry,
    addon_id: &str,
    panel_id: Option<&str>,
    audience: &[String],
    policy: &RoutePolicy<'_>,
) -> Vec<std::sync::Arc<UiConnection>> {
    let users: Vec<&str> = audience.iter().map(String::as_str).collect();
    let mut visible: HashMap<(String, bool), bool> = HashMap::new();
    registry
        .connections_with_panel(&users, policy.org_id, addon_id, panel_id)
        .into_iter()
        .filter(|c| {
            *visible
                .entry((c.user_id.clone(), c.is_admin))
                .or_insert_with(|| (policy.visible_to)(&c.user_id, c.is_admin))
        })
        .collect()
}

/// [`deliver_one`], then every collection delta that waited for the reset this
/// message completed. A reset that ended without the last of them (one was
/// dropped) resets the panel.
#[allow(clippy::too_many_arguments)]
fn deliver(
    state: &mut SessionState,
    addon_id: &str,
    payload: UiPayload,
    members: &[MemberDecl],
    policy: &RoutePolicy<'_>,
    mode: EpochMode,
    correlation_id: Option<u64>,
    basis_seq: Option<u64>,
    source: DeltaSource,
    released: &mut Vec<ClosedPanel>,
) -> Result<Option<EnqueueOutcome>, Reject> {
    let collections: Vec<(String, String)> = collection_deltas(&payload)
        .map(|d| (d.panel_id.clone(), d.collection_id.clone()))
        .collect();
    let outcome = deliver_one(
        state,
        addon_id,
        payload,
        members,
        policy,
        mode,
        correlation_id,
        basis_seq,
        source,
        released,
    )?;
    if !collections.is_empty() && matches!(outcome, Some(EnqueueOutcome::Queued)) {
        while let Some((waiting, source)) = state.next_waiting_delta(addon_id) {
            let delivered = deliver_one(
                state,
                addon_id,
                waiting.payload,
                &[],
                policy,
                EpochMode::Strict,
                waiting.correlation_id,
                waiting.basis_seq,
                source,
                released,
            );
            match delivered {
                Ok(Some(EnqueueOutcome::Overflowed(closed))) => released.extend(closed),
                Ok(_) => {}
                // A window the reset does not reach reset the panel, as it
                // would have outside a reset; this message was delivered.
                Err(reason) => debug!(
                    addon = %addon_id,
                    reason,
                    "collection delta refused after the reset it waited for"
                ),
            }
        }
        for (panel_id, collection_id) in collections {
            if state.collection_torn(addon_id, &panel_id, &collection_id) {
                released.extend(state.reset_panel(addon_id, &panel_id, COLLECTION_GAP));
            }
        }
    }
    Ok(outcome)
}

/// Validates and adapts one message for one session and queues it. `None`
/// when the connection already holds everything the message carries, or keeps
/// it until a collection reset is complete.
/// Panels the call had to close (a collection gap, an overflow) are added
/// to `released`.
#[allow(clippy::too_many_arguments)]
fn deliver_one(
    state: &mut SessionState,
    addon_id: &str,
    mut payload: UiPayload,
    members: &[MemberDecl],
    policy: &RoutePolicy<'_>,
    mode: EpochMode,
    correlation_id: Option<u64>,
    basis_seq: Option<u64>,
    source: DeltaSource,
    released: &mut Vec<ClosedPanel>,
) -> Result<Option<EnqueueOutcome>, Reject> {
    state.try_consume_credit().map_err(|e| e.kind())?;
    if state.should_grant_credits() {
        state.grant_credits(UI_CREDIT_GRANT);
    }
    let mut gap = None;
    // A shell commits to the collab mirror only once its message is queued;
    // a panel closed or opened again meanwhile refuses it as a whole.
    let saved = carries_shell(&payload).then(|| state.checkpoint());
    let prepared = match &mut payload {
        UiPayload::Batch(batch) => {
            let answers = (correlation_id, basis_seq);
            prepare_batch(
                batch, state, addon_id, members, policy, mode, answers, source, &mut gap,
            )
        }
        single => {
            let empty = MemberDecl::default();
            let decl = members.first().unwrap_or(&empty);
            prepare(
                single, state, addon_id, decl, policy, mode, source, &mut gap,
            )
        }
    };
    match prepared {
        Ok(Prepared::Send) => {
            if !state.shells_live() {
                if let Some(saved) = saved {
                    state.restore(saved);
                }
                return Err(STALE_EPOCH);
            }
        }
        Ok(Prepared::Skip) => return Ok(None),
        Ok(Prepared::Hold(source)) => {
            hold(state, payload, (correlation_id, basis_seq), source);
            return Ok(None);
        }
        Err(reason) => {
            if let Some(saved) = saved {
                state.restore(saved);
            }
            // The browser would read the delta as a gap and resync; Core
            // asks for that resync instead of sending what cannot apply.
            if let Some(panel_id) = gap {
                released.extend(state.reset_panel(addon_id, &panel_id, COLLECTION_GAP));
            }
            return Err(reason);
        }
    }
    let outcome = state.enqueue(OutboxItem {
        payload,
        correlation_id,
        basis_seq,
    });
    match &outcome {
        EnqueueOutcome::Queued => {
            // The session lock held since the check keeps every panel as it
            // was, so this commit finds them opening.
            state.commit_shells();
        }
        // The connection is going away: the shell is not registered.
        EnqueueOutcome::Closed => match saved {
            Some(saved) => state.restore(saved),
            None => state.discard_shells(),
        },
        // The overflow closed every panel; the reset tells the browser.
        EnqueueOutcome::Overflowed(_) => state.discard_shells(),
    }
    Ok(Some(outcome))
}

/// Keeps a collection delta until the reset it follows is complete.
fn hold(
    state: &mut SessionState,
    payload: UiPayload,
    (correlation_id, basis_seq): (Option<u64>, Option<u64>),
    source: DeltaSource,
) {
    let bytes = encoded_len(&payload);
    let item = OutboxItem {
        payload,
        correlation_id,
        basis_seq,
    };
    state.hold_collection_delta(item, source, bytes);
}

/// Whether a message is or holds a panel shell.
fn carries_shell(payload: &UiPayload) -> bool {
    match payload {
        UiPayload::PanelShell(_) => true,
        UiPayload::Batch(b) => b.members.iter().any(|m| carries_shell(&m.body)),
        _ => false,
    }
}

/// Tags an addon may send. Requests come from the browser, acknowledgements,
/// panel errors and resets are the host's own words - an addon that could
/// send an `ActionAck` could settle another action's optimistic edits.
fn addon_may_send(payload: &UiPayload) -> bool {
    matches!(
        payload,
        UiPayload::PanelShell(_)
            | UiPayload::SlotContent(_)
            | UiPayload::SlotClear(_)
            | UiPayload::SlotShow(_)
            | UiPayload::SlotHide(_)
            | UiPayload::StateSnapshot(_)
            | UiPayload::StatePatch(_)
            | UiPayload::StateReset(_)
            | UiPayload::CollectionDelta(_)
            | UiPayload::Command(_)
            | UiPayload::Event(_)
            | UiPayload::Batch(_)
    )
}

/// The panel a message targets; `None` for messages that name no panel
/// (Command, Event), which go to any open panel of the addon.
fn payload_panel_id(payload: &UiPayload) -> Option<&str> {
    match payload {
        UiPayload::PanelShell(p) => Some(&p.panel_id),
        UiPayload::SlotContent(p) => Some(&p.panel_id),
        UiPayload::SlotClear(p) => Some(&p.panel_id),
        UiPayload::SlotShow(p) => Some(&p.panel_id),
        UiPayload::SlotHide(p) => Some(&p.panel_id),
        UiPayload::StateSnapshot(p) => Some(&p.panel_id),
        UiPayload::StatePatch(p) => Some(&p.panel_id),
        UiPayload::StateReset(p) => Some(&p.panel_id),
        UiPayload::CollectionDelta(p) => Some(&p.panel_id),
        UiPayload::Batch(b) => b.members.iter().find_map(|m| payload_panel_id(&m.body)),
        _ => None,
    }
}

// =============================================================================
// Validation of the message itself (once, for every recipient)
// =============================================================================

/// What a message (or one batch member) declares, found by `inspect`.
#[derive(Debug, Default)]
struct MemberDecl {
    report: TreeReport,
    /// Backend actions with their lanes; the declaration read last wins.
    actions: HashMap<String, ActionLane>,
}

/// Local action kinds a message may use, read once and only when the
/// message uses one.
struct Capabilities<'p> {
    allowed: &'p dyn Fn() -> HashSet<LocalActionKind>,
    loaded: Option<HashSet<LocalActionKind>>,
}

impl Capabilities<'_> {
    fn allow(&mut self, kind: LocalActionKind) -> Result<(), Reject> {
        let allowed = self.allowed;
        if self.loaded.get_or_insert_with(allowed).contains(&kind) {
            Ok(())
        } else {
            Err(refusal(kind))
        }
    }

    fn allow_report(&mut self, report: &TreeReport) -> Result<(), Reject> {
        for &discriminant in &report.local_actions {
            let kind =
                LocalActionKind::from_discriminant(discriminant).ok_or("local_action_unknown")?;
            self.allow(kind)?;
        }
        Ok(())
    }
}

/// Checks what does not depend on the recipient and collects each member's
/// declarations.
fn inspect(payload: &UiPayload, policy: &RoutePolicy<'_>) -> Result<Vec<MemberDecl>, Reject> {
    let mut caps = Capabilities {
        allowed: policy.allowed_local_actions,
        loaded: None,
    };
    match payload {
        UiPayload::Batch(batch) => {
            if batch.members.len() > BATCH_MAX_MEMBERS {
                return Err("batch_too_large");
            }
            batch
                .members
                .iter()
                .map(|m| inspect_member(&m.body, &mut caps))
                .collect()
        }
        single => Ok(vec![inspect_member(single, &mut caps)?]),
    }
}

fn inspect_member(payload: &UiPayload, caps: &mut Capabilities<'_>) -> Result<MemberDecl, Reject> {
    match payload {
        UiPayload::PanelShell(shell) => {
            // The host fills these fields per recipient after inspecting the guest payload.
            if shell.client.is_some() || shell.client_unavailable.is_some() {
                return Err("client_module_host_only");
            }
            let report = validate_shell_tree(shell).map_err(|e| tree_refusal(&e))?;
            caps.allow_report(&report)?;
            if shell.initial_commands.len() > MAX_COMMANDS_PER_MESSAGE {
                return Err("too_many_commands");
            }
            for command in &shell.initial_commands {
                validate_command(command, caps)?;
            }
            Ok(MemberDecl {
                report,
                actions: shell_actions(shell),
            })
        }
        UiPayload::SlotContent(content) => {
            let report =
                validate_tree(&content.fragment, TreeScope::Panel).map_err(|e| tree_refusal(&e))?;
            caps.allow_report(&report)?;
            let mut actions = ActionCollector::default();
            // Validated just above, so the walk cannot fail.
            let _ = walk_component(&content.fragment, false, &mut actions);
            Ok(MemberDecl {
                actions: actions.0,
                report,
            })
        }
        UiPayload::CollectionDelta(delta) => {
            delta.validate().map_err(delta_refusal)?;
            if encoded_len(delta) > COLLECTION_CHUNK_TARGET_BYTES {
                return Err("collection_delta_too_large");
            }
            Ok(MemberDecl::default())
        }
        UiPayload::Command(command) => {
            validate_command(command, caps)?;
            Ok(MemberDecl::default())
        }
        UiPayload::Batch(_) => Err("nested_batch"),
        _ => Ok(MemberDecl::default()),
    }
}

/// Backend actions of a shell in the order `walk_shell` reads it: layout,
/// static slot fragments, templates, shortcuts and the palette (its backend
/// section runs on the `latest` lane).
fn shell_actions(shell: &PanelShell) -> HashMap<String, ActionLane> {
    let mut actions = ActionCollector::default();
    // `validate_shell` walked the same shell without an error.
    let _ = walk_shell(shell, &mut actions);
    actions.0
}

/// Backend actions of a tree in reading order, so the declaration read last
/// decides an action's lane - a handler or a component's `*action_id` field
/// alike. (`TreeReport.backend_actions` lets a handler win over a field.)
#[derive(Default)]
struct ActionCollector(HashMap<String, ActionLane>);

impl TreeVisitor for ActionCollector {
    fn handler(&mut self, handler: &Handler, _: &Site<'_>, _: bool, _: &WalkContext) {
        if let Handler::Backend {
            action_id, lane, ..
        }
        | Handler::Both {
            action_id, lane, ..
        } = handler
        {
            self.0.insert(action_id.clone(), *lane);
        }
    }

    fn declared_action(
        &mut self,
        action_id: &str,
        lane: ActionLane,
        _: &Site<'_>,
        _: &WalkContext,
    ) {
        if !action_id.is_empty() {
            self.0.insert(action_id.to_owned(), lane);
        }
    }
}

/// Stable refusal reason of a local action kind the addon may not use.
fn refusal(kind: LocalActionKind) -> Reject {
    match kind {
        LocalActionKind::ShowModal => "local_action_not_approved:show_modal",
        LocalActionKind::HideModal => "local_action_not_approved:hide_modal",
        LocalActionKind::ToggleSlot => "local_action_not_approved:toggle_slot",
        LocalActionKind::SetState => "local_action_not_approved:set_state",
        LocalActionKind::DeleteState => "local_action_not_approved:delete_state",
        LocalActionKind::Toggle => "local_action_not_approved:toggle",
        LocalActionKind::Increment => "local_action_not_approved:increment",
        LocalActionKind::Navigate => "local_action_not_approved:navigate",
        LocalActionKind::Focus => "local_action_not_approved:focus",
        LocalActionKind::Scroll => "local_action_not_approved:scroll",
        LocalActionKind::Copy => "local_action_not_approved:copy",
        LocalActionKind::Confirm => "local_action_not_approved:confirm",
        LocalActionKind::Validate => "local_action_not_approved:validate",
        LocalActionKind::Debounce => "local_action_not_approved:debounce",
        LocalActionKind::Sequence => "local_action_not_approved:sequence",
        LocalActionKind::Conditional => "local_action_not_approved:conditional",
        LocalActionKind::Noop => "local_action_not_approved:noop",
        LocalActionKind::ListAdd => "local_action_not_approved:list_add",
        LocalActionKind::ListRemove => "local_action_not_approved:list_remove",
        LocalActionKind::ListMove => "local_action_not_approved:list_move",
        LocalActionKind::FlushDebounce => "local_action_not_approved:flush_debounce",
        LocalActionKind::ListReplace => "local_action_not_approved:list_replace",
    }
}

/// Stable refusal kind of a tree. The error's own text names component ids
/// and chords; only this kind goes to logs and audit rows.
fn tree_refusal(error: &TreeError) -> Reject {
    match error {
        TreeError::Walk(WalkError::DepthExceeded) => "tree_too_deep",
        TreeError::Walk(WalkError::TooManyComponents) => "tree_too_many_components",
        TreeError::Walk(WalkError::UnknownTag(_)) => "unknown_component_tag",
        TreeError::Walk(WalkError::UnknownField { .. }) => "unknown_component_field",
        TreeError::Walk(WalkError::Shape { .. }) => "component_field_shape",
        TreeError::Walk(WalkError::DuplicateSiblingId { .. }) => "duplicate_sibling_id",
        TreeError::Handler { .. } => "handler_limits",
        TreeError::HandlerPath { .. } => "handler_path",
        TreeError::ItemPathOutsideTemplate { .. } => "item_path_outside_template",
        TreeError::ItemPathWritten { .. } => "item_path_written",
        TreeError::Shell(_) => "shell_declaration",
        TreeError::Chord { .. } => "shortcut_chord",
        TreeError::UnknownClientHandler { .. } => "unknown_action",
    }
}

fn delta_refusal(error: CollectionDeltaError) -> Reject {
    match error {
        CollectionDeltaError::BadCollectionId => "collection_delta_id",
        CollectionDeltaError::SeqNotAfterBase => "collection_delta_seq",
        CollectionDeltaError::TooManyItems => "collection_delta_too_many_items",
        CollectionDeltaError::ItemNotAMap => "collection_delta_item_shape",
        CollectionDeltaError::BadItemId => "collection_delta_item_id",
        CollectionDeltaError::DuplicateItemId => "collection_delta_duplicate_id",
        CollectionDeltaError::RemoveWithReset => "collection_delta_remove_with_reset",
    }
}

/// Encoded size of a value, counted without building the bytes.
fn encoded_len<T: minicbor::Encode<()>>(value: &T) -> usize {
    struct Count(usize);
    impl minicbor::encode::Write for Count {
        type Error = core::convert::Infallible;
        fn write_all(&mut self, buf: &[u8]) -> Result<(), Self::Error> {
            self.0 += buf.len();
            Ok(())
        }
    }
    let mut encoder = minicbor::Encoder::new(Count(0));
    match encoder.encode(value) {
        Ok(_) => encoder.into_writer().0,
        // Nothing that fails to encode can be sent.
        Err(_) => usize::MAX,
    }
}

// =============================================================================
// Adapting a message to one recipient
// =============================================================================

/// Checks the message's epoch against the recipient's panel (Strict) or takes
/// the recipient's epoch (Current).
fn adopt_epoch(
    state: &SessionState,
    addon_id: &str,
    panel_id: &str,
    epoch: &mut u64,
    mode: EpochMode,
) -> Result<(), Reject> {
    let current = state
        .get_panel(addon_id, panel_id)
        .ok_or("panel_not_open")?
        .panel_epoch;
    match mode {
        EpochMode::Strict if *epoch != current => Err("epoch_mismatch"),
        _ => {
            *epoch = current;
            Ok(())
        }
    }
}

/// State messages wait for the panel's shell: the browser drops them until
/// the shell arrives, so a revision taken before it would be a gap the next
/// patch turns into a resync.
fn require_shell(state: &SessionState, addon_id: &str, panel_id: &str) -> Result<(), Reject> {
    if state.is_shell_registered(addon_id, panel_id) {
        Ok(())
    } else {
        Err("shell_not_registered")
    }
}

/// §8.3: addon-initiated state writes cannot touch reserved namespaces.
fn check_writable(path: &StatePath) -> Result<(), Reject> {
    if let Some(PathSegment::Key(root)) = path.segments.first() {
        SessionState::validate_state_path_writable(root).map_err(|e| e.kind())?;
    }
    Ok(())
}

/// Outcome of adapting a message to one recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prepared {
    Send,
    /// A collection delta the connection already holds.
    Skip,
    /// A collection delta the connection takes only after a reset it waits
    /// for or is taking from another call.
    Hold(DeltaSource),
}

/// Validates one (non-batch) message against a session and rewrites what the
/// host owns: the sender's addon id, the panel epoch, state revisions and the
/// shell's i18n table. A collection delta that would leave a gap names its
/// panel in `gap`.
#[allow(clippy::too_many_arguments)]
fn prepare(
    payload: &mut UiPayload,
    state: &mut SessionState,
    addon_id: &str,
    decl: &MemberDecl,
    policy: &RoutePolicy<'_>,
    mode: EpochMode,
    source: DeltaSource,
    gap: &mut Option<String>,
) -> Result<Prepared, Reject> {
    // The addon binary stamps its compile-time package id into every payload,
    // but multi-instance addons run under a host-assigned instance id. The
    // host is authoritative about sender identity - this also prevents an
    // addon from impersonating another addon's panels.
    match payload {
        UiPayload::PanelShell(shell) => {
            shell.addon_id = addon_id.to_owned();
            adopt_epoch(
                state,
                addon_id,
                &shell.panel_id,
                &mut shell.panel_epoch,
                mode,
            )?;
            // `__ui` gets its starting values only from `shell.ui`.
            for entry in &shell.initial_state {
                check_writable(&entry.path)?;
            }
            // Whatever the addon sent is replaced: the texts are the package's.
            // The shell is measured with them, before the panel records it.
            let locale = panel_text_locale(state, addon_id, &shell.panel_id);
            shell.i18n = (policy.i18n)(&locale);
            match policy.client {
                Some(Ok(module)) => shell.client = Some(module.clone()),
                Some(Err(reason)) => shell.client_unavailable = Some(*reason),
                None => {}
            }
            check_client_declarations(shell, &decl.report).map_err(|e| tree_refusal(&e))?;
            if encoded_len(&*shell) > UI_MESSAGE_MAX_BYTES {
                return Err(SHELL_TOO_LARGE);
            }
            let slots: HashSet<String> = shell.slots.iter().map(|s| s.id.clone()).collect();
            // A slot the client owns gets its content from the client only:
            // the addon may not fill it, not even with a static default.
            let client_slots: HashSet<String> = shell
                .slots
                .iter()
                .filter(|s| s.owner == Some(SlotOwner::Client))
                .map(|s| s.id.clone())
                .collect();
            if shell.slots.iter().any(|s| {
                s.owner == Some(SlotOwner::Client)
                    && matches!(s.default_state, SlotDefault::Static { .. })
            }) {
                return Err("slot_owned_by_client");
            }
            state
                .register_shell(
                    addon_id,
                    &shell.panel_id,
                    shell.panel_epoch,
                    slots,
                    decl.actions.clone(),
                    Vec::new(),
                    Vec::new(),
                )
                .map_err(|e| e.kind())?;
            let ownership = state
                .get_panel_mut(addon_id, &shell.panel_id)
                .ok_or("panel_not_open")?;
            ownership.client = policy.client.cloned();
            let observes = |name: &str, initial: &tentaflow_sdk_spec::protocol::value::Value| {
                shell.initial_state.iter().any(|entry| {
                    matches!(entry.path.segments.as_slice(),
                        [PathSegment::Key(key)] if key == name)
                        && &entry.value == initial
                })
            };
            ownership.observes_collab_store = observes(
                tentaflow_sdk_spec::COLLAB_STORE_REVISION,
                &tentaflow_sdk_spec::protocol::value::Value::Text(String::new()),
            );
            ownership.observes_collab_notices = observes(
                tentaflow_sdk_spec::COLLAB_NOTICE_REVISION,
                &tentaflow_sdk_spec::protocol::value::Value::Null,
            );
            let templates = shell.templates.iter().map(|t| t.id.clone()).collect();
            state
                .register_shell_catalog(
                    addon_id,
                    &shell.panel_id,
                    templates,
                    &shell.collections,
                    client_slots,
                )
                .map_err(|e| e.kind())?;
            Ok(Prepared::Send)
        }
        UiPayload::SlotContent(content) => {
            content.addon_id = addon_id.to_owned();
            adopt_epoch(
                state,
                addon_id,
                &content.panel_id,
                &mut content.panel_epoch,
                mode,
            )?;
            state
                .validate_slot_write(addon_id, &content.panel_id, &content.slot_id)
                .map_err(|e| e.kind())?;
            for entry in content.state_overlay.iter().flatten() {
                check_writable(&entry.path)?;
            }
            let ownership = state
                .get_panel(addon_id, &content.panel_id)
                .ok_or("panel_not_open")?;
            if decl
                .report
                .client_handlers
                .iter()
                .any(|name| match &ownership.client {
                    Some(Ok(module)) => !module.client_fns.contains(name),
                    Some(Err(_)) => false,
                    None => true,
                })
            {
                return Err("unknown_action");
            }
            if !decl
                .report
                .template_refs
                .iter()
                .all(|t| ownership.declared_templates.contains(t))
            {
                return Err("template_not_declared");
            }
            if !decl
                .report
                .collection_refs
                .iter()
                .all(|c| ownership.declares_collection(c))
            {
                return Err("collection_not_declared");
            }
            if !decl.actions.is_empty() {
                state.extend_declared_actions(addon_id, &content.panel_id, decl.actions.clone());
            }
            Ok(Prepared::Send)
        }
        UiPayload::SlotClear(msg) => {
            msg.addon_id = addon_id.to_owned();
            adopt_epoch(state, addon_id, &msg.panel_id, &mut msg.panel_epoch, mode)?;
            state
                .validate_slot_write(addon_id, &msg.panel_id, &msg.slot_id)
                .map_err(|e| e.kind())?;
            Ok(Prepared::Send)
        }
        UiPayload::SlotShow(msg) => {
            msg.addon_id = addon_id.to_owned();
            adopt_epoch(state, addon_id, &msg.panel_id, &mut msg.panel_epoch, mode)?;
            state
                .validate_slot_ownership(addon_id, &msg.panel_id, &msg.slot_id)
                .map_err(|e| e.kind())?;
            Ok(Prepared::Send)
        }
        UiPayload::SlotHide(msg) => {
            msg.addon_id = addon_id.to_owned();
            adopt_epoch(state, addon_id, &msg.panel_id, &mut msg.panel_epoch, mode)?;
            state
                .validate_slot_ownership(addon_id, &msg.panel_id, &msg.slot_id)
                .map_err(|e| e.kind())?;
            Ok(Prepared::Send)
        }
        UiPayload::StateSnapshot(snap) => {
            snap.addon_id = addon_id.to_owned();
            adopt_epoch(state, addon_id, &snap.panel_id, &mut snap.panel_epoch, mode)?;
            require_shell(state, addon_id, &snap.panel_id)?;
            // Every chunk of a split snapshot must carry the revision its last
            // chunk commits (state-store.js `applySnapshot`), and the host
            // assigns revisions per message, so a chunk could never commit.
            if snap.truncated {
                return Err("snapshot_truncated");
            }
            for entry in &snap.entries {
                check_writable(&entry.path)?;
            }
            let (_, new) = state
                .next_state_revision(addon_id, &snap.panel_id)
                .map_err(|e| e.kind())?;
            snap.state_revision = new;
            Ok(Prepared::Send)
        }
        UiPayload::StatePatch(patch) => {
            patch.addon_id = addon_id.to_owned();
            adopt_epoch(
                state,
                addon_id,
                &patch.panel_id,
                &mut patch.panel_epoch,
                mode,
            )?;
            require_shell(state, addon_id, &patch.panel_id)?;
            for op in &patch.ops {
                check_writable(&op.path)?;
            }
            let (base, new) = state
                .next_state_revision(addon_id, &patch.panel_id)
                .map_err(|e| e.kind())?;
            patch.base_revision = base;
            patch.new_revision = new;
            Ok(Prepared::Send)
        }
        UiPayload::StateReset(reset) => {
            reset.addon_id = addon_id.to_owned();
            adopt_epoch(
                state,
                addon_id,
                &reset.panel_id,
                &mut reset.panel_epoch,
                mode,
            )?;
            require_shell(state, addon_id, &reset.panel_id)?;
            let (_, new) = state
                .next_state_revision(addon_id, &reset.panel_id)
                .map_err(|e| e.kind())?;
            reset.new_revision = new;
            Ok(Prepared::Send)
        }
        // Outside the state revision chain; continuity is per connection.
        UiPayload::CollectionDelta(delta) => {
            delta.addon_id = addon_id.to_owned();
            adopt_epoch(
                state,
                addon_id,
                &delta.panel_id,
                &mut delta.panel_epoch,
                mode,
            )?;
            require_shell(state, addon_id, &delta.panel_id)?;
            match state.apply_collection_delta(addon_id, &delta.panel_id, delta, source) {
                Ok(CollectionStep::Deliver) => Ok(Prepared::Send),
                Ok(CollectionStep::AlreadyHeld) => Ok(Prepared::Skip),
                Ok(CollectionStep::Hold(source)) => Ok(Prepared::Hold(source)),
                Err(CollectionRefusal::NotDeclared) => Err("collection_not_declared"),
                Err(CollectionRefusal::Derived) => Err("collection_derived"),
                Err(CollectionRefusal::Gap) => {
                    *gap = Some(delta.panel_id.clone());
                    Err(COLLECTION_GAP)
                }
                Err(CollectionRefusal::TooManyItems) => Err("collection_max_items"),
                Err(CollectionRefusal::Poisoned) => Err("collection_refused_earlier"),
            }
        }
        UiPayload::Command(_) => Ok(Prepared::Send),
        UiPayload::Event(event) => {
            event.source_addon_id = addon_id.to_owned();
            let segments = event_topic_segments(event);
            state
                .validate_event_publish(addon_id, &segments)
                .map_err(|e| e.kind())?;
            Ok(Prepared::Send)
        }
        UiPayload::Batch(_) => Err("nested_batch"),
        _ => Err("host_only_tag"),
    }
}

/// Maximum batch members enforced at the host level.
const BATCH_MAX_MEMBERS: usize = tentaflow_sdk_spec::BATCH_MAX_MEMBERS;

/// Prepares every member with the same rules as a standalone message. A batch
/// is applied whole or not at all: a refused member undoes the declarations,
/// revisions and collection progress the members before it took. A delta the
/// connection already holds leaves the batch, and one that has to follow a
/// reset leaves it to wait like a delta sent alone: the batch is atomic for
/// what it shows now, and its collection change comes with the reset. A batch
/// left empty is not sent.
#[allow(clippy::too_many_arguments)]
fn prepare_batch(
    batch: &mut tentaflow_sdk_spec::Batch,
    state: &mut SessionState,
    addon_id: &str,
    members: &[MemberDecl],
    policy: &RoutePolicy<'_>,
    mode: EpochMode,
    answers: (Option<u64>, Option<u64>),
    source: DeltaSource,
    gap: &mut Option<String>,
) -> Result<Prepared, Reject> {
    let checkpoint = state.checkpoint();
    let empty = MemberDecl::default();
    let mut left_out = Vec::new();
    for (i, member) in batch.members.iter_mut().enumerate() {
        let decl = members.get(i).unwrap_or(&empty);
        match prepare(
            &mut member.body,
            state,
            addon_id,
            decl,
            policy,
            mode,
            source,
            gap,
        ) {
            Ok(Prepared::Send) => {}
            Ok(Prepared::Skip) => left_out.push(i),
            Ok(Prepared::Hold(source)) => {
                hold(state, member.body.clone(), answers, source);
                left_out.push(i);
            }
            Err(e) => {
                state.restore(checkpoint);
                return Err(e);
            }
        }
    }
    // Core grew the batch by the shells' texts: it must still be one frame.
    let carries_shell = batch
        .members
        .iter()
        .any(|m| matches!(m.body, UiPayload::PanelShell(_)));
    if carries_shell && encoded_len(&*batch) > UI_MESSAGE_MAX_BYTES {
        state.restore(checkpoint);
        return Err(SHELL_TOO_LARGE);
    }
    if left_out.is_empty() {
        return Ok(Prepared::Send);
    }
    let mut index = 0;
    batch.members.retain(|_| {
        let keep = !left_out.contains(&index);
        index += 1;
        keep
    });
    Ok(if batch.members.is_empty() {
        Prepared::Skip
    } else {
        Prepared::Send
    })
}

fn event_topic_segments(
    event: &tentaflow_sdk_spec::protocol::ui::event::Event,
) -> Vec<(String, String)> {
    use tentaflow_sdk_spec::protocol::ui::event::TopicSegment;
    event
        .topic
        .segments
        .iter()
        .map(|seg| match seg {
            TopicSegment::Literal { value } => ("literal".to_owned(), value.clone()),
            TopicSegment::Id { value } => ("id".to_owned(), value.clone()),
        })
        .collect()
}

/// Defense-in-depth: validates security-sensitive Command fields even though
/// the SDK spec decoder already rejects invalid values. Catches a decoder that
/// grows laxer without this check following it. The refusal names the rule,
/// never the URL or file name, which may come from user input. A command the
/// browser runs like a local action needs that action's capability.
fn validate_command(cmd: &Command, caps: &mut Capabilities<'_>) -> Result<(), Reject> {
    match cmd {
        Command::NavigateExternal { url, .. } => {
            if !url.starts_with("https://") {
                return Err("navigate_external_not_https");
            }
        }
        Command::Download { filename, .. } => {
            if filename.is_empty() || filename.len() > 128 {
                return Err("download_filename_length");
            }
            if !filename
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
            {
                return Err("download_filename_characters");
            }
        }
        Command::Copy { .. } => caps.allow(LocalActionKind::Copy)?,
        Command::Confirm { .. } => caps.allow(LocalActionKind::Confirm)?,
        _ => {}
    }
    Ok(())
}

// =============================================================================
// ui_notify - user notification
// =============================================================================

/// Host function: shows the user a notification.
///
/// ABI:
/// - title_ptr/title_len: notification title (UTF-8)
/// - body_ptr/body_len: notification body (UTF-8)
/// - level: `NotifyLevel` number; an unknown number is refused
/// - Returns: 0 or an `AbiError` code
pub fn ui_notify(
    mut caller: WasmCaller<'_, AddonState>,
    title_ptr: i32,
    title_len: i32,
    body_ptr: i32,
    body_len: i32,
    level: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    let title = match read_guest_string(&memory, &caller, title_ptr, title_len) {
        Some(s) => s.to_string(),
        None => return AbiError::Operation.as_i32(),
    };

    let body = match read_guest_string(&memory, &caller, body_ptr, body_len) {
        Some(s) => s.to_string(),
        None => return AbiError::Operation.as_i32(),
    };

    let Some(level) = u16::try_from(level).ok().and_then(NotifyLevel::from_number) else {
        return AbiError::Operation.as_i32();
    };

    // Notifications need their own permission, separate from "ui".
    if !check_permission(caller.data(), "notifications", None) {
        audit_log(
            caller.data(),
            "ui.notify",
            Some("notifications"),
            None,
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    let addon_id = caller.data().addon_id.clone();
    // Title and body are addon text (a note title, a contact name), so they go
    // neither to the log nor to the bus: the ring buffer keeps the last 4096
    // events and wildcard subscribers receive every event. Level and sizes are
    // enough to see that a notification happened.
    debug!(
        addon = %addon_id,
        level = level.as_str(),
        title_bytes = title.len(),
        body_bytes = body.len(),
        "ui_notify"
    );
    caller
        .data()
        .event_bus
        .publish(crate::addon::event_bus::Event {
            org_id: crate::addon::worker_org(caller.data().org_id.as_deref()).to_owned(),
            event_type: "ui.notification".to_string(),
            source_addon: Some(addon_id),
            source_user: caller.data().user_id.clone(),
            payload: serde_json::json!({
                "level": level.as_str(),
                "title_bytes": title.len(),
                "body_bytes": body.len(),
            }),
            timestamp: chrono::Utc::now(),
        });

    audit_log(
        caller.data(),
        "ui.notify",
        Some("notifications"),
        None,
        "ok",
        None,
    );

    AbiError::Ok.as_i32()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::ui_session::{LaneTicket, UiOutbox};
    use std::sync::Arc;
    use tentaflow_sdk_spec::protocol::control::CborMap;
    use tentaflow_sdk_spec::protocol::ui::a11y::EventKind;
    use tentaflow_sdk_spec::protocol::ui::bind::BindRef;
    use tentaflow_sdk_spec::protocol::ui::collection::{
        CollectionDecl, CollectionDelta, CollectionDerive,
    };
    use tentaflow_sdk_spec::protocol::ui::component::{Component, HandlerMap};
    use tentaflow_sdk_spec::protocol::ui::handler::{FailurePolicy, LocalAction};
    use tentaflow_sdk_spec::protocol::ui::palette::{
        PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource,
    };
    use tentaflow_sdk_spec::protocol::ui::panel::{PersistShape, TemplateDecl, TextTable, UiDecl};
    use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
    use tentaflow_sdk_spec::protocol::ui::slot::{
        CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility, StateEntry,
    };
    use tentaflow_sdk_spec::protocol::ui::slot_msg::{SlotClear, SlotContent};
    use tentaflow_sdk_spec::protocol::ui::state::{StatePatch, StateReset, StateSnapshot};
    use tentaflow_sdk_spec::protocol::ui::tokens::{
        Density, FlexAlign, NavigateTarget, Spacing, TextStyle,
    };
    use tentaflow_sdk_spec::protocol::value::Value;
    use tentaflow_sdk_spec::{Batch, BatchMember, Envelope};

    const ADDON: &str = "notes";

    fn path(keys: &[&str]) -> StatePath {
        StatePath::new(keys.iter().map(|k| PathSegment::Key((*k).into())).collect())
    }

    fn text(id: &str) -> Component {
        text_with(id, BindRef::Literal(Value::Text("x".into())))
    }

    fn text_with(id: &str, content: BindRef) -> Component {
        tentaflow_sdk_spec::Text {
            content,
            style: TextStyle::Body,
            tone: None,
            align: None,
            wrap: None,
            max_lines: None,
            format: None,
            streaming: None,
            highlights: None,
        }
        .into_component(id)
        .unwrap()
    }

    fn stack(id: &str, children: Vec<Component>) -> Component {
        tentaflow_sdk_spec::Stack {
            gap: Spacing::Zero,
            align: FlexAlign::Start,
            children,
            padding: None,
            justify: None,
            style: None,
            responsive: None,
        }
        .into_component(id)
        .unwrap()
    }

    fn with_handler(id: &str, handler: Handler) -> Component {
        let mut c = text(id);
        c.handlers = Some(HandlerMap(vec![(EventKind::Click, handler)]));
        c
    }

    fn backend(action_id: &str, lane: ActionLane) -> Handler {
        Handler::Backend {
            action_id: action_id.into(),
            params: CborMap::default(),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane,
            include_state: Vec::new(),
        }
    }

    fn backend_handler(id: &str, action_id: &str, lane: ActionLane) -> Component {
        with_handler(id, backend(action_id, lane))
    }

    fn list(template: &str, collection: &str) -> Component {
        tentaflow_sdk_spec::List {
            items_path: StatePath::default(),
            item_template_id: template.into(),
            divider: false,
            density: Density::Default,
            virtualize: true,
            empty_state: None,
            max_visible: None,
            collection_id: Some(collection.into()),
            query: None,
            row_height_px: Some(48),
            selected_path: None,
            orientation: None,
        }
        .into_component("rows")
        .unwrap()
    }

    fn panel_shell(panel_epoch: u64, layout: Component) -> PanelShell {
        PanelShell {
            addon_id: "compiled-package-id".into(),
            panel_id: "main".into(),
            panel_epoch,
            layout,
            slots: vec![SlotDecl {
                id: "content".into(),
                semantics: SlotSemantics::MainContent,
                default_state: SlotDefault::Empty,
                cache_policy: CachePolicy::None,
                visibility: SlotVisibility::Always,
                max_payload_bytes: None,
                owner: None,
            }],
            initial_state: vec![],
            initial_commands: vec![],
            ui: None,
            templates: Vec::new(),
            collections: Vec::new(),
            i18n: None,
            shortcuts: Vec::new(),
            palette: None,
            client: None,
            client_unavailable: None,
        }
    }

    fn shell(panel_epoch: u64, layout: Component) -> UiPayload {
        UiPayload::PanelShell(panel_shell(panel_epoch, layout))
    }

    /// A shell with the `row` template and the `rows` collection.
    fn catalog_shell(panel_epoch: u64) -> UiPayload {
        let mut s = panel_shell(panel_epoch, text("root"));
        s.templates = vec![TemplateDecl {
            id: "row".into(),
            root: text_with("title", BindRef::Bound(path(&["__item", "title"]))),
        }];
        s.collections = vec![CollectionDecl {
            id: "rows".into(),
            max_items: 3,
            derive: None,
        }];
        UiPayload::PanelShell(s)
    }

    fn patch_at(panel_epoch: u64, target: StatePath) -> UiPayload {
        UiPayload::StatePatch(StatePatch {
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch,
            base_revision: 0,
            new_revision: 0,
            ops: vec![PatchOp {
                path: target,
                op: PatchOpKind::Set {
                    value: Value::U64(1),
                },
            }],
        })
    }

    fn patch(panel_epoch: u64, base: u64, new: u64) -> UiPayload {
        let mut p = patch_at(panel_epoch, path(&["items"]));
        if let UiPayload::StatePatch(sp) = &mut p {
            sp.base_revision = base;
            sp.new_revision = new;
        }
        p
    }

    fn slot_with(panel_epoch: u64, slot: &str, fragment: Component) -> UiPayload {
        UiPayload::SlotContent(SlotContent {
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch,
            slot_id: slot.into(),
            fragment,
            state_overlay: None,
        })
    }

    fn slot_content(panel_epoch: u64, slot: &str) -> UiPayload {
        slot_with(panel_epoch, slot, text("x"))
    }

    fn snapshot(panel_epoch: u64, entries: Vec<StateEntry>) -> UiPayload {
        UiPayload::StateSnapshot(StateSnapshot {
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch,
            state_revision: 0,
            entries,
            truncated: false,
        })
    }

    fn item(id: &str) -> Value {
        Value::Map(vec![(Value::Text("id".into()), Value::Text(id.into()))])
    }

    fn delta(base: u64, seq: u64, reset: bool, ids: &[&str]) -> UiPayload {
        UiPayload::CollectionDelta(CollectionDelta {
            origin: None,
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch: 0,
            collection_id: "rows".into(),
            base_seq: base,
            seq,
            upserts: ids.iter().map(|id| item(id)).collect(),
            removes: Vec::new(),
            reset,
            final_chunk: true,
        })
    }

    /// Routes a payload the way `ui_render_cbor` does after decoding it.
    fn route(
        reg: &SessionRegistry,
        user: Option<&str>,
        stamp: Option<&UiCallStamp>,
        payload: UiPayload,
    ) -> Result<usize, RouteError> {
        route_with(reg, user, stamp, payload, &RoutePolicy::default())
    }

    fn route_with(
        reg: &SessionRegistry,
        user: Option<&str>,
        stamp: Option<&UiCallStamp>,
        payload: UiPayload,
        policy: &RoutePolicy<'_>,
    ) -> Result<usize, RouteError> {
        route_ui_payload(
            reg,
            ADDON,
            user,
            stamp,
            CompletionMark::now(),
            stamp.map_or_else(CallId::next, |s| s.ticket.call()),
            payload,
            policy,
        )
    }

    /// `route` for a call that started at `started_at`.
    fn route_started(
        reg: &SessionRegistry,
        user: Option<&str>,
        stamp: Option<&UiCallStamp>,
        started_at: CompletionMark,
        payload: UiPayload,
    ) -> Result<usize, RouteError> {
        route_ui_payload(
            reg,
            ADDON,
            user,
            stamp,
            started_at,
            stamp.map_or_else(CallId::next, |s| s.ticket.call()),
            payload,
            &RoutePolicy::default(),
        )
    }

    /// One connection of `user` with the notes main panel open and `shell`
    /// registered; returns (outbox, epoch).
    fn open_with(
        reg: &SessionRegistry,
        conn: u64,
        user: &str,
        shell: impl Fn(u64) -> UiPayload,
    ) -> (Arc<UiOutbox>, u64) {
        let outbox = reg.register(conn, user, false, SessionRegistry::test_org());
        let epoch = reg.open_panel(conn, ADDON, "main").unwrap();
        let stamp = stamp(conn, epoch, 1, UiCallKind::PanelOpen);
        route(reg, Some(user), Some(&stamp), shell(epoch)).unwrap();
        // The shell itself is not what these tests look at.
        outbox.pop_encoded().unwrap();
        (outbox, epoch)
    }

    fn open_with_shell(reg: &SessionRegistry, conn: u64, user: &str) -> (Arc<UiOutbox>, u64) {
        open_with(reg, conn, user, |epoch| shell(epoch, text("root")))
    }

    fn stamp(conn: u64, epoch: u64, intent: u64, kind: UiCallKind) -> UiCallStamp {
        UiCallStamp {
            connection_id: conn,
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            panel_id: "main".into(),
            panel_epoch: epoch,
            intent,
            kind,
            lane: ActionLane::Serial,
            supersede_key: None,
            ticket: LaneTicket::new(),
        }
    }

    fn drain(outbox: &UiOutbox) -> Vec<Envelope<UiPayload>> {
        std::iter::from_fn(|| outbox.pop_encoded())
            .map(|b| minicbor::decode(&b).unwrap())
            .collect()
    }

    fn revision(reg: &SessionRegistry, conn: u64) -> u64 {
        reg.get(conn)
            .unwrap()
            .lock()
            .get_panel(ADDON, "main")
            .unwrap()
            .state_revision
    }

    // =========================================================================
    // Routing
    // =========================================================================

    #[test]
    fn stream_completion_messages_carry_its_basis_and_no_correlation() {
        let reg = SessionRegistry::new();
        let (a, epoch_a) = open_with_shell(&reg, 1, "u");
        let (b, _) = open_with_shell(&reg, 2, "u");

        let s = stamp(1, epoch_a, 44, UiCallKind::StreamCompletion);
        assert_eq!(
            route(&reg, Some("u"), Some(&s), slot_content(epoch_a, "content")),
            Ok(1)
        );
        let got = drain(&a);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].correlation_id, got[0].basis_seq), (None, Some(44)));
        assert!(drain(&b).is_empty());

        // Strict epoch: a reopened panel refuses it.
        let stale = stamp(1, epoch_a + 1_000, 45, UiCallKind::StreamCompletion);
        assert!(route(
            &reg,
            Some("u"),
            Some(&stale),
            slot_content(epoch_a + 1_000, "content")
        )
        .is_err());
    }

    #[test]
    fn action_messages_go_to_the_stamped_connection_with_its_intent() {
        let reg = SessionRegistry::new();
        let (a, epoch_a) = open_with_shell(&reg, 1, "u");
        let (b, _) = open_with_shell(&reg, 2, "u");

        let s = stamp(1, epoch_a, 41, UiCallKind::Action);
        assert_eq!(
            route(&reg, Some("u"), Some(&s), slot_content(epoch_a, "content")),
            Ok(1)
        );

        let got = drain(&a);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].correlation_id, Some(41));
        assert_eq!(got[0].basis_seq, Some(41));
        match &got[0].payload {
            UiPayload::SlotContent(c) => assert_eq!(c.addon_id, ADDON),
            other => panic!("unexpected {other:?}"),
        }
        assert!(
            drain(&b).is_empty(),
            "the other tab gets nothing of this action"
        );
    }

    #[test]
    fn no_recipient_sends_nothing() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        // No panel open: a background call has nobody to paint.
        assert_eq!(route(&reg, Some("u"), None, patch(1, 0, 0)), Ok(0));
        // No user at all: never broadcast.
        assert_eq!(route(&reg, None, None, patch(1, 0, 0)), Ok(0));
        assert!(drain(&outbox).is_empty());
    }

    #[test]
    fn stamped_call_to_a_closed_panel_is_an_error() {
        let reg = SessionRegistry::new();
        let (_, epoch) = open_with_shell(&reg, 1, "u");
        assert!(reg.close_panel(1, ADDON, "main", epoch));
        let s = stamp(1, epoch, 5, UiCallKind::Action);
        assert!(matches!(
            route(&reg, Some("u"), Some(&s), patch(epoch, 0, 0)),
            Err(RouteError::Rejected("panel_not_open"))
        ));
    }

    /// A page that gave up an open before it learned the epoch closes it by
    /// the open's intent; the shell the addon renders afterwards commits
    /// nothing.
    #[test]
    fn a_shell_of_an_open_abandoned_by_its_intent_is_refused() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        reg.set_panel_context(1, ADDON, "main", epoch, 9, "en", &[]);
        assert!(reg.close_panel_by_intent(1, ADDON, "main", 9));
        let s = stamp(1, epoch, 9, UiCallKind::PanelOpen);
        assert!(route(&reg, Some("u"), Some(&s), shell(epoch, text("root"))).is_err());
        assert!(drain(&outbox).is_empty());
        assert!(!reg.get(1).unwrap().lock().is_ready_at(ADDON, "main", epoch));
    }

    /// A shell the queue did not take never makes its panel ready for
    /// collab: the browser will not get it.
    #[test]
    fn a_shell_the_closed_queue_refused_leaves_the_panel_not_ready() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        reg.set_panel_context(1, ADDON, "main", epoch, 9, "en", &[]);
        outbox.close();
        let s = stamp(1, epoch, 9, UiCallKind::PanelOpen);
        let _ = route(&reg, Some("u"), Some(&s), shell(epoch, text("root")));
        assert!(!reg.get(1).unwrap().lock().is_ready_at(ADDON, "main", epoch));
    }

    /// A batch of a real open whose delta would leave a gap is refused
    /// whole: its shell registers nothing, the panel is never ready for
    /// collab, and the tab hears `PanelReset{collection_gap}`.
    #[test]
    fn a_refused_open_batch_rolls_its_shell_back() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        reg.set_panel_context(1, ADDON, "main", epoch, 9, "en", &[]);
        let batch = refused_batch(epoch, Some(catalog_shell(epoch)));
        let s = stamp(1, epoch, 9, UiCallKind::PanelOpen);
        assert!(route(&reg, Some("u"), Some(&s), batch).is_err());
        let got = drain(&outbox);
        assert_eq!(got.len(), 1);
        assert!(matches!(&got[0].payload, UiPayload::PanelReset(r) if r.reason == COLLECTION_GAP));
        let connection = reg.get(1).unwrap();
        let session = connection.lock();
        assert!(session.get_panel(ADDON, "main").is_none());
        assert!(!session.is_ready_at(ADDON, "main", epoch));
    }

    /// An atomic batch whose second delta would leave a gap, after `shell`
    /// when one is given.
    fn refused_batch(epoch: u64, shell: Option<UiPayload>) -> UiPayload {
        let at_epoch = |mut payload: UiPayload| {
            if let UiPayload::CollectionDelta(d) = &mut payload {
                d.panel_epoch = epoch;
            }
            payload
        };
        let member = |body: UiPayload| BatchMember {
            tag: body.tag(),
            body,
        };
        UiPayload::Batch(Batch {
            atomic: true,
            members: shell
                .into_iter()
                .chain([
                    at_epoch(delta(0, 1, true, &["a"])),
                    at_epoch(delta(5, 6, false, &["x"])),
                ])
                .map(member)
                .collect(),
        })
    }

    /// A browser `Open` waiting for the addon in a ready panel is answered
    /// `Cancelled` when a refused batch resets that panel: a real open,
    /// registered by the collab service, not a reservation made by hand.
    #[test]
    fn a_refused_batch_cancels_a_pending_browser_open_of_its_panel() {
        use crate::collab::{CollabStoreDecl, RoomKey};
        use tentaflow_sdk_spec::{CollabAccess, CollabFrame, CollabOpenRefusal};
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let org = crate::services::org::DEFAULT_ORG_ID;
            let pool = crate::addon::storage_sql::open_addon_db(org, ADDON).expect("db");
            pool.get()
                .expect("conn")
                .execute_batch(
                    "CREATE TABLE docs (id TEXT PRIMARY KEY);
                     CREATE TABLE doc_updates (id TEXT PRIMARY KEY, doc_id TEXT NOT NULL,
                       kind INTEGER, data BLOB, author_user_id TEXT, node_id TEXT,
                       created_at INTEGER);",
                )
                .expect("schema");
            pool.set_collab_tables(&["doc_updates".to_string()])
                .expect("collab tables");
            let decl = Arc::new(CollabStoreDecl {
                name: "docs".into(),
                parent_table: "docs".into(),
                updates_table: "doc_updates".into(),
                doc_column: "doc_id".into(),
                file_store: None,
                stt_alias: None,
                versions_table: None,
            });
            // Collab state is process-wide: a connection id no other test uses.
            let conn = uuid::Uuid::new_v4().as_u64_pair().0 | 1 << 63;
            let reg = SessionRegistry::new();
            let (outbox, epoch) = open_with(&reg, conn, "u", catalog_shell);
            let collab = crate::collab::global().register_connection(conn, "u");
            crate::collab::global().attach_browser(
                conn,
                reg.opens(conn).expect("opens"),
                Arc::new(move |_, _| Ok((decl.clone(), org.to_string(), None))),
                Arc::new(move || Some(org.to_string())),
            );
            crate::collab::global()
                .on_frame(
                    conn,
                    CollabFrame::Open {
                        request_id: 7,
                        addon_id: ADDON.into(),
                        panel_id: "main".into(),
                        panel_epoch: epoch,
                        doc_id: "d1".into(),
                        want: CollabAccess::Write,
                    },
                )
                .expect("open frame");
            assert!(collab.drain().is_empty(), "the open waits for the addon");

            let s = stamp(conn, epoch, 9, UiCallKind::Action);
            assert!(route(&reg, Some("u"), Some(&s), refused_batch(epoch, None)).is_err());
            assert!(drain(&outbox)
                .iter()
                .any(|e| matches!(&e.payload, UiPayload::PanelReset(r) if r.reason == COLLECTION_GAP)));
            assert_eq!(
                collab.drain(),
                vec![CollabFrame::OpenRefused {
                    request_id: 7,
                    reason: CollabOpenRefusal::Cancelled,
                }]
            );
            crate::collab::global().drop_connection(conn);
            crate::collab::global().release(&RoomKey {
                org_id: org.into(),
                addon_id: ADDON.into(),
                doc_id: "d1".into(),
            });
        });
    }

    #[test]
    fn superseded_call_is_refused() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 5, UiCallKind::Action);
        s.ticket.supersede();
        assert_eq!(
            route(&reg, Some("u"), Some(&s), patch(epoch, 0, 0)),
            Err(RouteError::Superseded)
        );
        assert!(drain(&outbox).is_empty());
    }

    #[test]
    fn host_assigns_revisions_whatever_the_addon_sent() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 7, UiCallKind::Action);
        for _ in 0..2 {
            route(&reg, Some("u"), Some(&s), patch(epoch, 0, 0)).unwrap();
        }
        // An addon still sending its own (wrong) counters is overruled too.
        route(&reg, Some("u"), Some(&s), patch(epoch, 900, 901)).unwrap();
        let revs: Vec<(u64, u64)> = drain(&outbox)
            .into_iter()
            .map(|e| match e.payload {
                UiPayload::StatePatch(p) => (p.base_revision, p.new_revision),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(revs, vec![(0, 1), (1, 2), (2, 3)]);
    }

    #[test]
    fn snapshot_and_reset_take_the_next_revision() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 7, UiCallKind::Action);
        route(
            &reg,
            Some("u"),
            Some(&s),
            snapshot(
                epoch,
                vec![StateEntry {
                    path: path(&["count"]),
                    value: Value::U64(1),
                }],
            ),
        )
        .unwrap();
        route(
            &reg,
            Some("u"),
            Some(&s),
            UiPayload::StateReset(StateReset {
                addon_id: ADDON.into(),
                panel_id: "main".into(),
                panel_epoch: epoch,
                new_revision: 0,
            }),
        )
        .unwrap();
        let got = drain(&outbox);
        assert!(matches!(&got[0].payload, UiPayload::StateSnapshot(s) if s.state_revision == 1));
        assert!(matches!(&got[1].payload, UiPayload::StateReset(r) if r.new_revision == 2));
    }

    #[test]
    fn two_connections_keep_independent_revisions() {
        let reg = SessionRegistry::new();
        let (a, epoch_a) = open_with_shell(&reg, 1, "u");
        let (b, epoch_b) = open_with_shell(&reg, 2, "u");
        let sa = stamp(1, epoch_a, 3, UiCallKind::Action);
        let sb = stamp(2, epoch_b, 4, UiCallKind::Action);
        route(&reg, Some("u"), Some(&sa), patch(epoch_a, 0, 0)).unwrap();
        route(&reg, Some("u"), Some(&sa), patch(epoch_a, 0, 0)).unwrap();
        route(&reg, Some("u"), Some(&sb), patch(epoch_b, 0, 0)).unwrap();

        let last_rev = |outbox: &UiOutbox| match drain(outbox).pop().unwrap().payload {
            UiPayload::StatePatch(p) => (p.base_revision, p.new_revision),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(last_rev(&a), (1, 2));
        assert_eq!(last_rev(&b), (0, 1));
    }

    #[test]
    fn background_message_reaches_every_tab_with_its_own_basis_and_epoch() {
        let reg = SessionRegistry::new();
        let (a, epoch_a) = open_with_shell(&reg, 1, "u");
        let (b, epoch_b) = open_with_shell(&reg, 2, "u");
        let (other_user, _) = open_with_shell(&reg, 3, "someone-else");
        reg.get(1).unwrap().lock().complete_intent(17);
        reg.get(2).unwrap().lock().complete_intent(23);

        // The addon cannot know either tab's epoch; whatever it sent is replaced.
        assert_eq!(route(&reg, Some("u"), None, patch(0, 0, 0)), Ok(2));

        let ea = drain(&a).pop().unwrap();
        let eb = drain(&b).pop().unwrap();
        assert_eq!((ea.correlation_id, ea.basis_seq), (None, Some(17)));
        assert_eq!((eb.correlation_id, eb.basis_seq), (None, Some(23)));
        assert!(matches!(ea.payload, UiPayload::StatePatch(ref p) if p.panel_epoch == epoch_a));
        assert!(matches!(eb.payload, UiPayload::StatePatch(ref p) if p.panel_epoch == epoch_b));
        assert!(drain(&other_user).is_empty());
    }

    #[test]
    fn background_basis_is_taken_when_the_call_starts() {
        let reg = SessionRegistry::new();
        let (outbox, _) = open_with_shell(&reg, 1, "u");
        reg.get(1).unwrap().lock().complete_intent(10);
        // A tick starts and reads its data ...
        let started = CompletionMark::now();
        // ... while an action of the tab completes and writes its result ...
        reg.get(1).unwrap().lock().complete_intent(11);
        // ... and the tick's patch, delivered after that, keeps the older basis
        // so the browser does not let it overwrite the action's result.
        assert_eq!(
            route_started(&reg, Some("u"), None, started, patch(0, 0, 0)),
            Ok(1)
        );
        let env = drain(&outbox).pop().unwrap();
        assert_eq!((env.correlation_id, env.basis_seq), (None, Some(10)));

        // A tab opened after the call started had completed nothing by then.
        let (late, _) = open_with_shell(&reg, 2, "u");
        reg.get(2).unwrap().lock().complete_intent(3);
        assert_eq!(
            route_started(&reg, Some("u"), None, started, patch(0, 0, 0)),
            Ok(2)
        );
        assert_eq!(drain(&late).pop().unwrap().basis_seq, None);
    }

    #[test]
    fn state_messages_wait_for_the_shell() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let reset = UiPayload::StateReset(StateReset {
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch: epoch,
            new_revision: 0,
        });
        let mut early_delta = delta(0, 1, true, &["a"]);
        if let UiPayload::CollectionDelta(d) = &mut early_delta {
            d.panel_epoch = epoch;
        }
        for early in [
            patch(epoch, 0, 0),
            snapshot(epoch, vec![]),
            reset,
            early_delta,
        ] {
            assert_eq!(
                route(&reg, Some("u"), Some(&s), early),
                Err(RouteError::Rejected("shell_not_registered"))
            );
        }
        // Background work skips the tab too.
        assert_eq!(route(&reg, Some("u"), None, patch(0, 0, 0)), Ok(0));
        assert!(drain(&outbox).is_empty());
        assert_eq!(
            revision(&reg, 1),
            0,
            "a refused state message takes no revision"
        );

        // A shell and its first state in one batch is in order.
        let batch = UiPayload::Batch(Batch {
            atomic: true,
            members: vec![
                BatchMember {
                    tag: tentaflow_sdk_spec::UiTag::PanelShell,
                    body: shell(epoch, text("root")),
                },
                BatchMember {
                    tag: tentaflow_sdk_spec::UiTag::StateSnapshot,
                    body: snapshot(epoch, vec![]),
                },
            ],
        });
        assert_eq!(route(&reg, Some("u"), Some(&s), batch), Ok(1));
        assert_eq!(route(&reg, Some("u"), Some(&s), patch(epoch, 0, 0)), Ok(1));
        let revs: Vec<u64> = drain(&outbox)
            .into_iter()
            .map(|e| match e.payload {
                UiPayload::Batch(b) => match &b.members[1].body {
                    UiPayload::StateSnapshot(snap) => snap.state_revision,
                    other => panic!("unexpected {other:?}"),
                },
                UiPayload::StatePatch(p) => p.new_revision,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(revs, vec![1, 2]);
    }

    #[test]
    fn a_split_snapshot_from_an_addon_is_refused() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 7, UiCallKind::Action);
        let mut chunk = snapshot(epoch, vec![]);
        if let UiPayload::StateSnapshot(snap) = &mut chunk {
            snap.truncated = true;
        }
        assert_eq!(
            route(&reg, Some("u"), Some(&s), chunk),
            Err(RouteError::Rejected("snapshot_truncated"))
        );
        assert!(drain(&outbox).is_empty());
        assert_eq!(revision(&reg, 1), 0);
    }

    #[test]
    fn slot_content_with_a_stale_epoch_is_rejected() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let err = route(
            &reg,
            Some("u"),
            Some(&s),
            slot_content(epoch + 1_000, "content"),
        );
        assert_eq!(err, Err(RouteError::Rejected("epoch_mismatch")));

        let err = route(&reg, Some("u"), Some(&s), slot_content(epoch, "undeclared"));
        assert_eq!(err, Err(RouteError::Rejected("slot_ownership_violation")));
        assert!(drain(&outbox).is_empty());
    }

    #[test]
    fn slot_clear_checks_the_epoch_too() {
        let reg = SessionRegistry::new();
        let (_, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let stale = UiPayload::SlotClear(SlotClear {
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch: epoch + 1,
            slot_id: "content".into(),
        });
        assert!(route(&reg, Some("u"), Some(&s), stale).is_err());
    }

    #[test]
    fn reserved_namespace_writes_are_rejected() {
        let reg = SessionRegistry::new();
        let (_, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        for root in crate::addon::ui_session::RESERVED_STATE_ROOTS {
            let payload = UiPayload::StatePatch(StatePatch {
                addon_id: ADDON.into(),
                panel_id: "main".into(),
                panel_epoch: epoch,
                base_revision: 0,
                new_revision: 0,
                ops: vec![PatchOp {
                    path: path(&[root]),
                    op: PatchOpKind::Delete,
                }],
            });
            let err = route(&reg, Some("u"), Some(&s), payload);
            assert_eq!(
                err,
                Err(RouteError::Rejected("reserved_namespace")),
                "expected rejection for root={root}"
            );
        }
        // A refused patch takes no revision.
        assert_eq!(revision(&reg, 1), 0);
    }

    #[test]
    fn an_addon_write_to_ui_is_refused_on_all_four_routes() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let tab = || path(&["__ui", "tab"]);
        let entry = || StateEntry {
            path: tab(),
            value: Value::Text("notes".into()),
        };
        let refused = Err(RouteError::Rejected("reserved_namespace"));

        // 1. StatePatch.
        assert_eq!(
            route(&reg, Some("u"), Some(&s), patch_at(epoch, tab())),
            refused
        );
        // 2. Slot overlay.
        let mut overlay = slot_content(epoch, "content");
        if let UiPayload::SlotContent(c) = &mut overlay {
            c.state_overlay = Some(vec![entry()]);
        }
        assert_eq!(route(&reg, Some("u"), Some(&s), overlay), refused);
        // 4. StateSnapshot.
        assert_eq!(
            route(&reg, Some("u"), Some(&s), snapshot(epoch, vec![entry()])),
            refused
        );
        assert!(drain(&outbox).is_empty());
        assert_eq!(revision(&reg, 1), 0);

        // 3. PanelShell.initial_state; the same value as a `ui` default is
        // the one way an addon sets it.
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let mut bad = panel_shell(epoch, text("root"));
        bad.initial_state = vec![entry()];
        assert_eq!(
            route(&reg, Some("u"), Some(&s), UiPayload::PanelShell(bad)),
            refused
        );
        assert!(!reg
            .get(1)
            .unwrap()
            .lock()
            .is_shell_registered(ADDON, "main"));
        let mut good = panel_shell(epoch, text("root"));
        good.ui = Some(UiDecl {
            defaults: vec![entry()],
            persist: vec![tab()],
            persist_shapes: vec![PersistShape::Enum {
                values: vec!["notes".into()],
            }],
        });
        assert_eq!(
            route(&reg, Some("u"), Some(&s), UiPayload::PanelShell(good)),
            Ok(1)
        );
        assert_eq!(drain(&outbox).len(), 1);
    }

    #[test]
    fn initial_state_writing_committed_is_refused() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let mut bad = panel_shell(epoch, text("root"));
        bad.initial_state = vec![StateEntry {
            path: path(&["__committed", "notes"]),
            value: Value::Array(vec![]),
        }];
        assert_eq!(
            route(&reg, Some("u"), Some(&s), UiPayload::PanelShell(bad)),
            Err(RouteError::Rejected("reserved_namespace"))
        );
        assert!(drain(&outbox).is_empty());
        // Domain keys of the addon stay writable.
        let mut ok = panel_shell(epoch, text("root"));
        ok.initial_state = vec![StateEntry {
            path: path(&["notes"]),
            value: Value::Array(vec![]),
        }];
        assert_eq!(
            route(&reg, Some("u"), Some(&s), UiPayload::PanelShell(ok)),
            Ok(1)
        );
    }

    #[test]
    fn copy_needs_an_approval_and_confirm_is_a_default() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let copy = Handler::Local(LocalAction::Copy {
            value: "private user text".into(),
        });
        let copying = || {
            shell(
                epoch,
                stack("root", vec![with_handler("copy", copy.clone())]),
            )
        };

        let refusal = route(&reg, Some("u"), Some(&s), copying());
        assert_eq!(
            refusal,
            Err(RouteError::Rejected("local_action_not_approved:copy"))
        );
        // The audit row gets this kind only: nothing the action carried.
        let RouteError::Rejected(kind) = refusal.unwrap_err() else {
            unreachable!()
        };
        assert!(!kind.contains("private"));
        assert!(!reg
            .get(1)
            .unwrap()
            .lock()
            .is_shell_registered(ADDON, "main"));

        // A Copy nested in a Confirm is found as well.
        let nested = Handler::Local(LocalAction::Confirm {
            title: "t".into(),
            message: "m".into(),
            destructive: false,
            then: Box::new(copy.clone()),
        });
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                shell(epoch, with_handler("c", nested))
            ),
            Err(RouteError::Rejected("local_action_not_approved:copy"))
        );
        // So is a Copy command.
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                UiPayload::Command(Command::Copy { value: "x".into() })
            ),
            Err(RouteError::Rejected("local_action_not_approved:copy"))
        );

        // Confirm alone needs no approval.
        let confirm = Handler::Local(LocalAction::Confirm {
            title: "Delete?".into(),
            message: "m".into(),
            destructive: true,
            then: Box::new(backend("delete", ActionLane::Serial)),
        });
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                shell(epoch, with_handler("del", confirm))
            ),
            Ok(1)
        );

        // An approval for the addon lets Copy through.
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let asked = std::cell::Cell::new(0);
        let approved = || {
            asked.set(asked.get() + 1);
            approved_local_kinds(Some(&LocalActionKind::ALL), |kind| {
                kind == LocalActionKind::Copy
            })
        };
        let policy = RoutePolicy {
            allowed_local_actions: &approved,
            ..RoutePolicy::default()
        };
        let layout = stack("root", vec![with_handler("copy", copy)]);
        assert_eq!(
            route_with(&reg, Some("u"), Some(&s), shell(epoch, layout), &policy),
            Ok(1)
        );
        assert_eq!(asked.get(), 1);
        // A message without a local action never reads the allowed set.
        route_with(
            &reg,
            Some("u"),
            Some(&s),
            slot_content(epoch, "content"),
            &policy,
        )
        .unwrap();
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn duplicate_sibling_ids_are_refused() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let twins = || stack("root", vec![text("a"), text("b"), text("a")]);
        assert_eq!(
            route(&reg, Some("u"), Some(&s), shell(epoch, twins())),
            Err(RouteError::Rejected("duplicate_sibling_id"))
        );
        route(&reg, Some("u"), Some(&s), shell(epoch, text("root"))).unwrap();
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", twins())
            ),
            Err(RouteError::Rejected("duplicate_sibling_id"))
        );
        // The same id under different parents is fine.
        let cousins = stack(
            "root",
            vec![stack("l", vec![text("a")]), stack("r", vec![text("a")])],
        );
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", cousins)
            ),
            Ok(1)
        );
    }

    #[test]
    fn item_paths_outside_a_template_are_refused() {
        let reg = SessionRegistry::new();
        let (_, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let item_text = text_with("t", BindRef::Bound(path(&["__item", "title"])));
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", item_text)
            ),
            Err(RouteError::Rejected("item_path_outside_template"))
        );
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                patch_at(epoch, path(&["__item", "x"]))
            ),
            Err(RouteError::Rejected("reserved_namespace"))
        );
    }

    #[test]
    fn templates_of_the_shell_resolve_from_a_fragment() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with(&reg, 1, "u", catalog_shell);
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", list("row", "rows"))
            ),
            Ok(1)
        );
        assert_eq!(drain(&outbox).len(), 1);
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", list("missing", "rows"))
            ),
            Err(RouteError::Rejected("template_not_declared"))
        );
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", list("row", "other"))
            ),
            Err(RouteError::Rejected("collection_not_declared"))
        );
        // A panel whose shell declares no template accepts no reference.
        let (_, plain) = open_with_shell(&reg, 2, "u");
        let s2 = stamp(2, plain, 3, UiCallKind::Action);
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s2),
                slot_with(plain, "content", list("row", "rows"))
            ),
            Err(RouteError::Rejected("template_not_declared"))
        );
    }

    #[test]
    fn host_only_tags_from_an_addon_are_rejected() {
        use tentaflow_sdk_spec::protocol::ids::ClientActionId;
        use tentaflow_sdk_spec::protocol::ui::action::{ActionAck, ActionStatus};
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let forged = UiPayload::ActionAck(ActionAck {
            addon_id: ADDON.into(),
            panel_id: "main".into(),
            panel_epoch: epoch,
            action_id: "save".into(),
            client_action_id: ClientActionId::from_bytes([1; 16]),
            status: ActionStatus::Ok,
        });
        assert!(matches!(
            route(&reg, Some("u"), Some(&s), forged),
            Err(RouteError::Rejected(_))
        ));
        assert!(drain(&outbox).is_empty());
    }

    #[test]
    fn client_handlers_follow_the_recipient_shell_including_batches() {
        use crate::addon::bundled::{client_fixture, panel_client};
        let dir = tempfile::tempdir().unwrap();
        let (db, packages) = client_fixture(dir.path());
        let unavailable = panel_client(&db, ADDON, 7, &packages);
        db.write()
            .unwrap()
            .execute(
                "UPDATE addons SET installed_bundle_hash=?1 WHERE addon_id=?2",
                rusqlite::params![packages[0].hash, ADDON],
            )
            .unwrap();
        let mut module = panel_client(&db, ADDON, 7, &packages).unwrap().unwrap();
        module.client_fns = vec!["toggle".into()];
        let allowed = Some(Ok(module.clone()));
        module.client_fns.clear();
        let missing = Some(Ok(module));
        let client = || {
            with_handler(
                "go",
                Handler::Client {
                    handler: "toggle".into(),
                    params: CborMap::default(),
                    include_state: vec![],
                },
            )
        };
        let reg = SessionRegistry::new();
        for (conn, status, accepts) in [
            (1, allowed, true),
            (2, unavailable, true),
            (3, None, false),
            (4, missing, false),
        ] {
            let outbox = reg.register(conn, "u", false, SessionRegistry::test_org());
            let epoch = reg.open_panel(conn, ADDON, "main").unwrap();
            let open = stamp(conn, epoch, 1, UiCallKind::PanelOpen);
            let policy = RoutePolicy {
                client: status.as_ref(),
                ..RoutePolicy::default()
            };
            let result = route_with(
                &reg,
                Some("u"),
                Some(&open),
                shell(epoch, client()),
                &policy,
            );
            if !accepts {
                assert_eq!(result, Err(RouteError::Rejected("unknown_action")));
                assert!(drain(&outbox).is_empty());
                route_with(
                    &reg,
                    Some("u"),
                    Some(&open),
                    shell(epoch, text("root")),
                    &policy,
                )
                .unwrap();
            } else {
                result.unwrap();
            }
            let s = stamp(conn, epoch, 2, UiCallKind::ServerCall);
            let batch = UiPayload::Batch(Batch {
                atomic: true,
                members: vec![BatchMember {
                    tag: tentaflow_sdk_spec::UiTag::SlotContent,
                    body: slot_with(epoch, "content", client()),
                }],
            });
            let result = route(&reg, Some("u"), Some(&s), batch);
            if accepts {
                result.unwrap();
            } else {
                assert_eq!(result, Err(RouteError::Rejected("unknown_action")));
            }
        }
    }

    #[test]
    fn batch_is_applied_whole_or_not_at_all() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let batch = |second_slot: &str| {
            UiPayload::Batch(Batch {
                atomic: true,
                members: vec![
                    BatchMember {
                        tag: tentaflow_sdk_spec::UiTag::StatePatch,
                        body: patch(epoch, 0, 0),
                    },
                    BatchMember {
                        tag: tentaflow_sdk_spec::UiTag::SlotContent,
                        body: slot_content(epoch, second_slot),
                    },
                ],
            })
        };
        assert!(route(&reg, Some("u"), Some(&s), batch("missing")).is_err());
        // The patch of the refused batch took no revision.
        assert_eq!(revision(&reg, 1), 0);
        assert!(drain(&outbox).is_empty());

        route(&reg, Some("u"), Some(&s), batch("content")).unwrap();
        let got = drain(&outbox);
        match &got[0].payload {
            UiPayload::Batch(b) => {
                assert!(
                    matches!(&b.members[0].body, UiPayload::StatePatch(p) if p.new_revision == 1)
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    // =========================================================================
    // Declared actions
    // =========================================================================

    #[test]
    fn shell_registers_actions_with_their_lanes() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let layout = stack(
            "root",
            vec![
                backend_handler("a", "open_note", ActionLane::Latest),
                backend_handler("b", "save", ActionLane::Serial),
            ],
        );
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        route(&reg, Some("u"), Some(&s), shell(epoch, layout)).unwrap();

        let conn = reg.get(1).unwrap();
        let state = conn.lock();
        assert_eq!(
            state.validate_action(ADDON, "main", "open_note"),
            Ok(ActionLane::Latest)
        );
        assert_eq!(
            state.validate_action(ADDON, "main", "save"),
            Ok(ActionLane::Serial)
        );
        assert!(state.is_shell_registered(ADDON, "main"));
    }

    #[test]
    fn shell_declares_component_action_fields() {
        // AudioCapture carries its action as a declarative field (no
        // HandlerMap) - the renderer emits it itself, so registration must
        // pick it up from the catalog schema or the dispatch rejects it.
        let capture = tentaflow_sdk_spec::AudioCapture {
            action_id: "dictation_utterance".into(),
            mode: tentaflow_sdk_spec::AudioCaptureMode::Vad,
            silence_ms: None,
            min_speech_ms: None,
            language_hint: None,
            recording_path: None,
            disabled: None,
            active_path: None,
            variant: None,
            lane: None,
        }
        .into_component("mic")
        .unwrap();
        let actions = shell_actions(&panel_shell(1, stack("root", vec![capture])));
        assert_eq!(
            actions.get("dictation_utterance"),
            Some(&ActionLane::Serial)
        );
    }

    #[test]
    fn actions_of_templates_shortcuts_and_static_slots_are_declared() {
        let mut s = panel_shell(1, text("root"));
        s.templates = vec![TemplateDecl {
            id: "row".into(),
            root: backend_handler("r", "open_row", ActionLane::Latest),
        }];
        s.slots[0].default_state = SlotDefault::Static {
            fragment: backend_handler("f", "refresh", ActionLane::Serial),
        };
        s.shortcuts = vec![tentaflow_sdk_spec::protocol::ui::shortcut::ShortcutDecl {
            chord: "Mod+Shift+F".into(),
            handler: backend("find", ActionLane::Stream),
            in_editable: false,
        }];
        let actions = shell_actions(&s);
        assert_eq!(actions.get("open_row"), Some(&ActionLane::Latest));
        assert_eq!(actions.get("refresh"), Some(&ActionLane::Serial));
        assert_eq!(actions.get("find"), Some(&ActionLane::Stream));
    }

    fn search_box(action_id: &str, lane: Option<ActionLane>) -> Component {
        tentaflow_sdk_spec::SearchBox {
            bind_path: path(&["q"]),
            placeholder: BindRef::Literal(Value::Text("".into())),
            debounce_ms: 300,
            variant: tentaflow_sdk_spec::SearchVariant::Default,
            shortcut_hint: None,
            on_search_action_id: Some(action_id.into()),
            lane,
            size: None,
            icon: None,
        }
        .into_component(action_id)
        .unwrap()
    }

    #[test]
    fn the_component_declaration_read_last_decides_the_lane() {
        // A handler and then a component declaring the same action: the
        // component comes later in the layout, so its lane wins - and the
        // other way round for a handler that comes after the component.
        let layout = stack(
            "root",
            vec![
                backend_handler("h1", "search", ActionLane::Stream),
                search_box("search", Some(ActionLane::Latest)),
                search_box("ask", None),
                backend_handler("h2", "ask", ActionLane::Stream),
            ],
        );
        let actions = shell_actions(&panel_shell(1, layout));
        assert_eq!(actions.get("search"), Some(&ActionLane::Latest));
        assert_eq!(actions.get("ask"), Some(&ActionLane::Stream));
    }

    #[test]
    fn slot_fragment_extends_the_declared_actions() {
        let reg = SessionRegistry::new();
        let (_, epoch) = open_with_shell(&reg, 1, "u");
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let fragment = backend_handler("del", "delete_note", ActionLane::Serial);
        route(
            &reg,
            Some("u"),
            Some(&s),
            slot_with(epoch, "content", fragment),
        )
        .unwrap();
        assert_eq!(
            reg.get(1)
                .unwrap()
                .lock()
                .validate_action(ADDON, "main", "delete_note"),
            Ok(ActionLane::Serial)
        );
    }

    #[test]
    fn event_topic_must_be_declared() {
        use tentaflow_sdk_spec::protocol::ui::event::{Event as UiEvent, Topic, TopicSegment};
        let mut state = SessionState::new();
        state.open_panel(ADDON, "main", 1);
        state
            .register_shell(
                ADDON,
                "main",
                1,
                HashSet::new(),
                HashMap::new(),
                vec![crate::addon::ui_session::TopicPattern::parse(
                    "notes.*.updated",
                )],
                Vec::new(),
            )
            .unwrap();
        let event = |last: &str| {
            UiPayload::Event(UiEvent {
                source_addon_id: "someone-else".into(),
                topic: Topic::new(vec![
                    TopicSegment::Literal {
                        value: "notes".into(),
                    },
                    TopicSegment::Id {
                        value: "n-5".into(),
                    },
                    TopicSegment::Literal { value: last.into() },
                ]),
                payload: Value::Null,
                ts_ms: 1_700_000_000_000,
            })
        };
        let policy = RoutePolicy::default();
        let decl = MemberDecl::default();
        let mut ok = event("updated");
        prepare(
            &mut ok,
            &mut state,
            ADDON,
            &decl,
            &policy,
            EpochMode::Strict,
            DeltaSource::live(CallId::next()),
            &mut None,
        )
        .unwrap();
        assert!(matches!(ok, UiPayload::Event(ref e) if e.source_addon_id == ADDON));
        let err = prepare(
            &mut event("deleted"),
            &mut state,
            ADDON,
            &decl,
            &policy,
            EpochMode::Strict,
            DeltaSource::live(CallId::next()),
            &mut None,
        );
        assert_eq!(err, Err("event_topic_not_declared"));
    }

    // =========================================================================
    // Audience fan-out
    // =========================================================================

    #[test]
    fn an_audience_reaches_only_its_visible_members_with_the_panel_open() {
        let reg = SessionRegistry::new();
        let (a, _) = open_with_shell(&reg, 1, "alice");
        let (b, _) = open_with_shell(&reg, 2, "bob");
        let (c, _) = open_with_shell(&reg, 3, "carol");
        let asked = std::cell::RefCell::new(Vec::new());
        let visible_to = |user: &str, _is_admin: bool| {
            asked.borrow_mut().push(user.to_owned());
            user != "carol"
        };
        let audience = ["alice".to_owned(), "carol".to_owned(), "dave".to_owned()];
        let policy = RoutePolicy {
            audience: Some(&audience),
            visible_to: &visible_to,
            ..RoutePolicy::default()
        };
        // The instance's background user is bob: an audience replaces it.
        assert_eq!(
            route_with(&reg, Some("bob"), None, patch(0, 0, 0), &policy),
            Ok(1)
        );
        assert_eq!(drain(&a).len(), 1);
        assert!(drain(&b).is_empty(), "not in the audience");
        assert!(drain(&c).is_empty(), "may not see the addon");
        // Only users with the panel open are looked up.
        let mut looked_up = asked.borrow().clone();
        looked_up.sort();
        assert_eq!(looked_up, vec!["alice", "carol"]);
    }

    #[test]
    fn an_audience_reaches_every_tab_of_a_member() {
        let reg = SessionRegistry::new();
        let (a1, epoch1) = open_with_shell(&reg, 1, "alice");
        let (a2, epoch2) = open_with_shell(&reg, 2, "alice");
        let audience = ["alice".to_owned()];
        let policy = RoutePolicy {
            audience: Some(&audience),
            visible_to: &|_: &str, _: bool| true,
            ..RoutePolicy::default()
        };
        assert_eq!(route_with(&reg, None, None, patch(0, 0, 0), &policy), Ok(2));
        assert!(
            matches!(drain(&a1)[0].payload, UiPayload::StatePatch(ref p) if p.panel_epoch == epoch1)
        );
        assert!(
            matches!(drain(&a2)[0].payload, UiPayload::StatePatch(ref p) if p.panel_epoch == epoch2)
        );
    }

    #[test]
    fn a_call_answering_a_browser_request_names_no_audience() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with_shell(&reg, 1, "alice");
        let audience = ["alice".to_owned()];
        let policy = RoutePolicy {
            audience: Some(&audience),
            visible_to: &|_: &str, _: bool| true,
            ..RoutePolicy::default()
        };
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        assert_eq!(
            route_with(&reg, Some("alice"), Some(&s), patch(epoch, 0, 0), &policy),
            Err(RouteError::Rejected("audience_on_ui_call"))
        );
        assert!(drain(&outbox).is_empty());
    }

    #[test]
    fn audience_bytes_are_a_canonical_list_of_user_ids() {
        let ok = minicbor::to_vec(vec!["alice".to_owned(), "bob".to_owned()]).unwrap();
        assert_eq!(decode_audience(&ok).unwrap(), vec!["alice", "bob"]);
        let empty = minicbor::to_vec(Vec::<String>::new()).unwrap();
        assert_eq!(decode_audience(&empty), Err("audience_size"));
        let too_many = minicbor::to_vec(
            (0..=UI_AUDIENCE_MAX)
                .map(|i| i.to_string())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(decode_audience(&too_many), Err("audience_size"));
        let blank = minicbor::to_vec(vec![String::new()]).unwrap();
        assert_eq!(decode_audience(&blank), Err("malformed_audience"));
        assert_eq!(decode_audience(&[0xff]), Err("malformed_audience"));
    }

    // =========================================================================
    // Collections
    // =========================================================================

    fn seqs(outbox: &UiOutbox) -> Vec<(u64, u64, bool)> {
        drain(outbox)
            .into_iter()
            .map(|e| match e.payload {
                UiPayload::CollectionDelta(d) => (d.base_seq, d.seq, d.reset),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[test]
    fn background_deltas_only_advance_the_workers_organization() {
        let reg = SessionRegistry::new();
        let open = |conn, org: &str| {
            let outbox = reg.register(
                conn,
                "u",
                false,
                Arc::new(crate::services::rbac::SessionOrgContext::fixed(org)),
            );
            let epoch = reg.open_panel(conn, ADDON, "main").unwrap();
            let mut st = stamp(conn, epoch, 1, UiCallKind::PanelOpen);
            st.org_id = org.to_owned();
            route(&reg, Some("u"), Some(&st), catalog_shell(epoch)).unwrap();
            outbox.pop_encoded().unwrap();
            outbox
        };
        let a = open(1, "org-a");
        let b = open(2, "org-b");
        let users = ["u".to_owned()];
        let mut policy = RoutePolicy {
            org_id: "org-a",
            visible_to: &|_, _| true,
            audience: Some(&users),
            ..RoutePolicy::default()
        };
        assert_eq!(
            route_with(&reg, None, None, delta(0, 1, true, &[]), &policy),
            Ok(1)
        );
        policy.audience = None;
        assert_eq!(
            route_with(&reg, Some("u"), None, delta(1, 2, false, &[]), &policy),
            Ok(1)
        );
        assert_eq!(seqs(&a), [(0, 1, true), (1, 2, false)]);
        assert!(seqs(&b).is_empty());
        policy.org_id = "org-b";
        assert_eq!(
            route_with(&reg, Some("u"), None, delta(0, 1, true, &["b"]), &policy),
            Ok(1)
        );
        assert_eq!(seqs(&b), [(0, 1, true)]);
    }

    #[test]
    fn every_tab_sees_its_collection_without_gaps() {
        let reg = SessionRegistry::new();
        let (a, epoch_a) = open_with(&reg, 1, "u", catalog_shell);
        let (b, epoch_b) = open_with(&reg, 2, "u", catalog_shell);

        assert_eq!(
            route(&reg, Some("u"), None, delta(0, 1, true, &["x"])),
            Ok(2)
        );
        // An action in tab A changes the collection; only A hears of it ...
        let s = stamp(1, epoch_a, 9, UiCallKind::Action);
        let mut answered = delta(1, 2, false, &["y"]);
        if let UiPayload::CollectionDelta(d) = &mut answered {
            d.panel_epoch = epoch_a;
        }
        assert_eq!(route(&reg, Some("u"), Some(&s), answered), Ok(1));
        // ... and the addon repeats it for everyone: A already holds it.
        assert_eq!(
            route(&reg, Some("u"), None, delta(1, 2, false, &["y"])),
            Ok(1)
        );
        assert_eq!(
            route(&reg, Some("u"), None, delta(2, 3, false, &["z"])),
            Ok(2)
        );

        let chain = vec![(0, 1, true), (1, 2, false), (2, 3, false)];
        assert_eq!(seqs(&a), chain);
        assert_eq!(seqs(&b), chain);
        // Outside the revision chain, with each tab's own epoch.
        assert_eq!(revision(&reg, 1), 0);
        assert_eq!(revision(&reg, 2), 0);
        let _ = epoch_b;
    }

    /// One chunk `(base, seq]` of a delta.
    fn chunk(base: u64, seq: u64, reset: bool, last: bool, ids: &[&str]) -> UiPayload {
        let mut payload = delta(base, seq, reset, ids);
        if let UiPayload::CollectionDelta(d) = &mut payload {
            d.final_chunk = last;
        }
        payload
    }

    /// What `call`, started by no browser request, sends.
    fn route_call(
        reg: &SessionRegistry,
        call: CallId,
        payload: UiPayload,
    ) -> Result<usize, RouteError> {
        route_ui_payload(
            reg,
            ADDON,
            Some("u"),
            None,
            CompletionMark::now(),
            call,
            payload,
            &RoutePolicy::default(),
        )
    }

    /// Reasons of the panel resets queued, whatever else is.
    fn resets(outbox: &UiOutbox) -> Vec<String> {
        drain(outbox)
            .into_iter()
            .filter_map(|env| match env.payload {
                UiPayload::PanelReset(r) => Some(r.reason),
                _ => None,
            })
            .collect()
    }

    /// Regression: with a fan-out working through a backlog, each of its
    /// windows landed before or between the chunks of the open's reset and
    /// reset the panel, whose next open met the next window - a list of 10 000
    /// notes reopened dozens of times. The windows follow the reset instead,
    /// also one whose base is the reset's last chunk so far: taken as the next
    /// chunk it ended the reset, and the real last chunk was lost.
    #[test]
    fn windows_of_another_sender_follow_the_reset_in_progress() {
        let reg = SessionRegistry::new();
        let (a, _) = open_with(&reg, 1, "u", catalog_shell);
        let (reset, tick) = (CallId::next(), CallId::next());
        assert_eq!(
            route_call(&reg, tick, chunk(40, 50, false, true, &["held"])),
            Ok(0)
        );
        route_call(&reg, reset, chunk(97, 98, true, false, &["x"])).unwrap();
        assert_eq!(
            route_call(&reg, tick, chunk(50, 110, false, true, &["y"])),
            Ok(0)
        );
        route_call(&reg, reset, chunk(98, 99, false, false, &["y"])).unwrap();
        assert_eq!(
            route_call(&reg, tick, chunk(99, 120, false, true, &["z"])),
            Ok(0)
        );
        assert_eq!(seqs(&a), vec![(97, 98, true), (98, 99, false)]);
        route_call(&reg, reset, chunk(99, 100, false, true, &["z"])).unwrap();
        assert_eq!(
            seqs(&a),
            vec![(99, 100, false), (50, 110, false), (99, 120, false)]
        );
    }

    /// A chunked reset of another sender waits as a whole and is taken as one.
    #[test]
    fn a_second_chunked_reset_follows_the_first() {
        let reg = SessionRegistry::new();
        let (a, _) = open_with(&reg, 1, "u", catalog_shell);
        let (open, tick) = (CallId::next(), CallId::next());
        route_call(&reg, open, chunk(8, 9, true, false, &["x"])).unwrap();
        route_call(&reg, tick, chunk(18, 19, true, false, &["x"])).unwrap();
        route_call(&reg, tick, chunk(19, 20, false, true, &["y"])).unwrap();
        route_call(&reg, open, chunk(9, 10, false, true, &["y"])).unwrap();
        assert_eq!(
            seqs(&a),
            vec![
                (8, 9, true),
                (9, 10, false),
                (18, 19, true),
                (19, 20, false)
            ]
        );
    }

    /// Regression: past the byte budget the oldest window went without a
    /// trace. Here that was the only one reaching 110; the windows the reset
    /// covers go first instead, and what cannot be kept resets the panel.
    #[test]
    fn windows_over_the_budget_are_dropped_lowest_first_and_never_silently() {
        let big = |base, seq| {
            let ids: Vec<String> = (0..4000).map(|i| format!("{i:0120}")).collect();
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            chunk(base, seq, false, true, &ids)
        };
        assert!(encoded_len(&big(1, 2)) > 480 * 1024);
        let reg = SessionRegistry::new();
        let (a, _) = open_with(&reg, 1, "u", catalog_shell);
        let (open, tick) = (CallId::next(), CallId::next());
        route_call(&reg, open, chunk(98, 99, true, false, &["x"])).unwrap();
        route_call(&reg, tick, chunk(100, 110, false, true, &["y"])).unwrap();
        for _ in 0..10 {
            route_call(&reg, tick, big(90, 100)).unwrap();
        }
        route_call(&reg, open, chunk(99, 100, false, true, &[])).unwrap();
        assert_eq!(
            seqs(&a),
            vec![(98, 99, true), (99, 100, false), (100, 110, false)]
        );

        let next = CallId::next();
        route_call(&reg, next, chunk(110, 111, true, false, &["x"])).unwrap();
        for i in 0..10 {
            route_call(&reg, tick, big(112 + i, 113 + i)).unwrap();
        }
        route_call(&reg, next, chunk(111, 112, false, true, &[])).unwrap();
        assert_eq!(resets(&a), vec![COLLECTION_GAP]);
    }

    /// Regression: a reset whose sender died left the panel stale until some
    /// later window came. The end of the call resets the panel - once, so an
    /// addon failing the same way on every open is not reopened forever.
    #[test]
    fn a_call_that_ends_inside_its_reset_resets_the_panel_once() {
        let reg = SessionRegistry::new();
        let (a, _) = open_with(&reg, 1, "u", catalog_shell);
        let tear = |outbox: &UiOutbox| {
            let call = CallId::next();
            route_call(&reg, call, chunk(8, 9, true, false, &["x"])).unwrap();
            reg.end_call(ADDON, call, None);
            resets(outbox)
        };
        let reopen = || {
            let epoch = reg.open_panel(1, ADDON, "main").unwrap();
            let open = stamp(1, epoch, 1, UiCallKind::PanelOpen);
            route(&reg, Some("u"), Some(&open), catalog_shell(epoch)).unwrap();
        };
        assert_eq!(tear(&a), vec![COLLECTION_GAP]);
        reopen();
        assert!(tear(&a).is_empty());
        // The half reset never continues: the next window is a gap.
        let late = route_call(&reg, CallId::next(), chunk(9, 10, false, true, &["y"]));
        assert_eq!(late, Ok(0));
        assert_eq!(resets(&a), vec![COLLECTION_GAP]);
        reopen();
        // A complete reset makes the next failure a new one.
        route_call(&reg, CallId::next(), chunk(9, 10, true, true, &["y"])).unwrap();
        assert!(tear(&a).is_empty());
        route_call(&reg, CallId::next(), chunk(10, 11, true, true, &["y"])).unwrap();
        let call = CallId::next();
        route_call(&reg, call, chunk(18, 19, true, false, &["x"])).unwrap();
        reg.end_call(ADDON, call, None);
        assert_eq!(resets(&a), vec![COLLECTION_GAP]);
    }

    /// An open that left windows waiting for a reset it did not send asks for
    /// one reopen; an addon that sends the reset later, from a job, keeps its
    /// panel and gets the windows behind that reset.
    #[test]
    fn an_open_without_its_first_reset_reopens_once_and_then_waits_for_it() {
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let open = || {
            let epoch = reg.open_panel(1, ADDON, "main").unwrap();
            let open = stamp(1, epoch, 1, UiCallKind::PanelOpen);
            route(&reg, Some("u"), Some(&open), catalog_shell(epoch)).unwrap();
            route_call(&reg, CallId::next(), chunk(10, 11, false, true, &["y"])).unwrap();
            reg.end_panel_open(ADDON, &open);
        };
        open();
        assert_eq!(resets(&outbox), vec![COLLECTION_GAP]);
        open();
        assert!(resets(&outbox).is_empty());
        route_call(&reg, CallId::next(), chunk(9, 10, true, true, &["x"])).unwrap();
        assert_eq!(seqs(&outbox), vec![(9, 10, true), (10, 11, false)]);
    }

    /// Regression: a batch lost its collection delta for good when the panel
    /// still waited for a reset. The rest of the batch shows now, the delta
    /// follows the reset.
    #[test]
    fn a_batched_delta_follows_the_reset_it_waits_for() {
        let reg = SessionRegistry::new();
        let (a, epoch) = open_with(&reg, 1, "u", catalog_shell);
        let batch = |base, seq| {
            UiPayload::Batch(Batch {
                atomic: true,
                members: [patch(epoch, 0, 1), chunk(base, seq, false, true, &["y"])]
                    .into_iter()
                    .map(|body| BatchMember {
                        tag: body.tag(),
                        body,
                    })
                    .collect(),
            })
        };
        let patches = |outbox: &UiOutbox| {
            drain(outbox)
                .iter()
                .map(|env| match &env.payload {
                    UiPayload::Batch(b) => format!("batch of {}", b.members.len()),
                    UiPayload::CollectionDelta(d) => format!("{}..{}", d.base_seq, d.seq),
                    other => panic!("unexpected {other:?}"),
                })
                .collect::<Vec<_>>()
        };
        let open = CallId::next();
        assert_eq!(route_call(&reg, CallId::next(), batch(100, 101)), Ok(1));
        route_call(&reg, open, chunk(98, 99, true, false, &["x"])).unwrap();
        assert_eq!(route_call(&reg, CallId::next(), batch(101, 102)), Ok(1));
        route_call(&reg, open, chunk(99, 100, false, true, &["x"])).unwrap();
        assert_eq!(
            patches(&a),
            [
                "batch of 1",
                "98..99",
                "batch of 1",
                "99..100",
                "100..101",
                "101..102"
            ]
        );
    }

    #[test]
    fn a_delta_that_would_leave_a_gap_resets_that_tab_only() {
        let reg = SessionRegistry::new();
        let (a, _) = open_with(&reg, 1, "u", catalog_shell);
        let (b, epoch_b) = open_with(&reg, 2, "u", catalog_shell);
        route(&reg, Some("u"), None, delta(0, 1, true, &["x"])).unwrap();
        drain(&a);
        drain(&b);
        // Tab B gets a change tab A never saw.
        let s = stamp(2, epoch_b, 9, UiCallKind::Action);
        let mut answered = delta(1, 2, false, &["y"]);
        if let UiPayload::CollectionDelta(d) = &mut answered {
            d.panel_epoch = epoch_b;
        }
        route(&reg, Some("u"), Some(&s), answered).unwrap();
        drain(&b);

        assert_eq!(
            route(&reg, Some("u"), None, delta(2, 3, false, &["z"])),
            Ok(1)
        );
        assert_eq!(seqs(&b), vec![(2, 3, false)]);
        let got = drain(&a);
        assert_eq!(got.len(), 1);
        assert!(matches!(&got[0].payload, UiPayload::PanelReset(r) if r.reason == COLLECTION_GAP));
        assert!(reg
            .get(1)
            .unwrap()
            .lock()
            .get_panel(ADDON, "main")
            .is_none());
    }

    #[test]
    fn collection_deltas_are_checked_before_routing() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with(&reg, 1, "u", catalog_shell);
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let mut undeclared = delta(0, 1, true, &["x"]);
        let mut bad_seq = delta(3, 3, false, &["x"]);
        let mut over = delta(0, 1, true, &["a", "b", "c", "d"]);
        for d in [&mut undeclared, &mut bad_seq, &mut over] {
            if let UiPayload::CollectionDelta(d) = d {
                d.panel_epoch = epoch;
            }
        }
        if let UiPayload::CollectionDelta(d) = &mut undeclared {
            d.collection_id = "other".into();
        }
        assert_eq!(
            route(&reg, Some("u"), Some(&s), undeclared),
            Err(RouteError::Rejected("collection_not_declared"))
        );
        assert_eq!(
            route(&reg, Some("u"), Some(&s), bad_seq),
            Err(RouteError::Rejected("collection_delta_seq"))
        );
        assert_eq!(
            route(&reg, Some("u"), Some(&s), over),
            Err(RouteError::Rejected("collection_max_items"))
        );
        let mut huge = delta(0, 1, true, &[]);
        if let UiPayload::CollectionDelta(d) = &mut huge {
            d.upserts = vec![Value::Map(vec![
                (Value::Text("id".into()), Value::Text("big".into())),
                (
                    Value::Text("body".into()),
                    Value::Bytes(vec![0; COLLECTION_CHUNK_TARGET_BYTES]),
                ),
            ])];
        }
        assert_eq!(
            route(&reg, Some("u"), Some(&s), huge),
            Err(RouteError::Rejected("collection_delta_too_large"))
        );
        assert!(drain(&outbox).is_empty());
    }

    /// An action reply and a background tick send overlapping windows of
    /// one feed clock: neither resets a tab, a late older delta is skipped,
    /// and no tab is reset.
    #[test]
    fn an_action_reply_and_a_tick_with_overlapping_windows_reset_no_tab() {
        let reg = SessionRegistry::new();
        let (a, epoch_a) = open_with(&reg, 1, "u", catalog_shell);
        let (b, _) = open_with(&reg, 2, "u", catalog_shell);
        assert_eq!(
            route(&reg, Some("u"), None, delta(0, 5, true, &["x"])),
            Ok(2)
        );
        // The action in tab A saved seq 6..=7 and answers with everything
        // after its own read mark 4.
        let s = stamp(1, epoch_a, 9, UiCallKind::Action);
        let mut answered = delta(4, 7, false, &["y"]);
        if let UiPayload::CollectionDelta(d) = &mut answered {
            d.panel_epoch = epoch_a;
        }
        assert_eq!(route(&reg, Some("u"), Some(&s), answered), Ok(1));
        // The tick fans out from its mark 5 up to 8: A overlaps, B continues.
        assert_eq!(
            route(&reg, Some("u"), None, delta(5, 8, false, &["y", "z"])),
            Ok(2)
        );
        // A tick delta built before the action arrives last: nobody needs it.
        assert_eq!(
            route(&reg, Some("u"), None, delta(5, 6, false, &["y"])),
            Ok(0)
        );
        assert_eq!(seqs(&a), vec![(0, 5, true), (4, 7, false), (5, 8, false)]);
        assert_eq!(seqs(&b), vec![(0, 5, true), (5, 8, false)]);
        for conn in [1, 2] {
            assert!(reg
                .get(conn)
                .unwrap()
                .lock()
                .get_panel(ADDON, "main")
                .is_some());
        }
    }

    /// A shell with the `notes` collection and the `tags` collection derived
    /// from it.
    fn derived_shell(panel_epoch: u64) -> UiPayload {
        let mut s = panel_shell(panel_epoch, text("root"));
        s.collections = vec![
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
        ];
        UiPayload::PanelShell(s)
    }

    #[test]
    fn a_delta_for_a_derived_collection_is_refused() {
        let reg = SessionRegistry::new();
        let (outbox, epoch) = open_with(&reg, 1, "u", derived_shell);
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let mut derived = delta(0, 1, true, &["work"]);
        if let UiPayload::CollectionDelta(d) = &mut derived {
            d.panel_epoch = epoch;
        }
        assert_eq!(
            route(&reg, Some("u"), Some(&s), derived),
            Err(RouteError::Rejected("collection_derived"))
        );
        // Background work skips the tab instead of resetting it.
        assert_eq!(
            route(&reg, Some("u"), None, delta(0, 1, true, &["work"])),
            Ok(0)
        );
        assert!(drain(&outbox).is_empty());
        assert!(reg
            .get(1)
            .unwrap()
            .lock()
            .get_panel(ADDON, "main")
            .is_some());
    }

    fn palette_shell(panel_epoch: u64) -> PanelShell {
        let mut s = panel_shell(panel_epoch, text("root"));
        s.collections = vec![CollectionDecl {
            id: "notes".into(),
            max_items: 10,
            derive: None,
        }];
        s.palette = Some(PaletteDecl {
            sources: vec![PaletteSource {
                id: "titles".into(),
                label: BindRef::Literal(Value::Text("Notes".into())),
                collection_id: "notes".into(),
                title_field: "title".into(),
                subtitle_field: None,
                conditions: Vec::new(),
                handler: backend("open_note", ActionLane::Serial),
            }],
            commands: vec![PaletteCommand {
                id: "new".into(),
                label: BindRef::Literal(Value::Text("New".into())),
                handler: backend("new_note", ActionLane::Serial),
            }],
            backend: Some(PaletteBackend {
                label: BindRef::Literal(Value::Text("Full text".into())),
                action_id: "palette_fts".into(),
                results_path: path(&["palette", "fts"]),
                min_query_chars: 2,
                handler: backend("open_hit", ActionLane::Serial),
            }),
        });
        s
    }

    fn list_op(action: LocalAction) -> Component {
        with_handler("op", Handler::Local(action))
    }

    /// N3 shell features are refused with a stable kind, never with the
    /// addon's own ids or texts.
    #[test]
    fn n3_shell_features_are_refused_with_stable_kinds() {
        let reg = SessionRegistry::new();
        reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let s = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        let refused =
            |shell: PanelShell| route(&reg, Some("u"), Some(&s), UiPayload::PanelShell(shell));

        let mut undeclared_source = palette_shell(epoch);
        undeclared_source.collections.clear();
        assert_eq!(
            refused(undeclared_source),
            Err(RouteError::Rejected("shell_declaration"))
        );

        let mut results_in_ui = palette_shell(epoch);
        if let Some(b) = results_in_ui
            .palette
            .as_mut()
            .and_then(|p| p.backend.as_mut())
        {
            b.results_path = path(&["__ui", "fts"]);
        }
        assert_eq!(
            refused(results_in_ui),
            Err(RouteError::Rejected("shell_declaration"))
        );

        let mut count_of_unknown = panel_shell(
            epoch,
            text_with(
                "trash",
                BindRef::CollectionCount {
                    collection_id: "notes".into(),
                    conditions: Vec::new(),
                },
            ),
        );
        assert_eq!(
            refused(count_of_unknown.clone()),
            Err(RouteError::Rejected("shell_declaration"))
        );
        count_of_unknown.collections = vec![CollectionDecl {
            id: "notes".into(),
            max_items: 10,
            derive: None,
        }];
        {
            // Accepted once declared (on another tab: a shell registers once).
            reg.register(2, "u", false, SessionRegistry::test_org());
            let epoch2 = reg.open_panel(2, ADDON, "main").unwrap();
            let s2 = stamp(2, epoch2, 1, UiCallKind::PanelOpen);
            count_of_unknown.panel_epoch = epoch2;
            assert_eq!(
                route(
                    &reg,
                    Some("u"),
                    Some(&s2),
                    UiPayload::PanelShell(count_of_unknown)
                ),
                Ok(1)
            );
        }

        let tabs = path(&["__ui", "tabs"]);
        let too_long = list_op(LocalAction::ListAdd {
            path: tabs.clone(),
            value: BindRef::Bound(path(&["__ui", "active_tab"])),
            max_len: 0,
            select_path: None,
        });
        assert_eq!(
            refused(panel_shell(epoch, too_long)),
            Err(RouteError::Rejected("handler_limits"))
        );
        let outside_ui = list_op(LocalAction::ListMove {
            path: path(&["tabs"]),
            value: BindRef::Bound(path(&["__ui", "active_tab"])),
            delta: 1,
        });
        assert_eq!(
            refused(panel_shell(epoch, outside_ui)),
            Err(RouteError::Rejected("handler_path"))
        );

        let mut selected_outside_ui = list("row", "notes");
        selected_outside_ui.fields.0.push((
            10,
            tentaflow_sdk_spec::protocol::ui::typed_field::encode_to_value(&path(&["sel"]))
                .unwrap(),
        ));
        let mut listing = panel_shell(epoch, selected_outside_ui);
        listing.templates = vec![TemplateDecl {
            id: "row".into(),
            root: text_with("title", BindRef::Bound(path(&["__item", "title"]))),
        }];
        listing.collections = vec![CollectionDecl {
            id: "notes".into(),
            max_items: 10,
            derive: None,
        }];
        assert_eq!(
            refused(listing),
            Err(RouteError::Rejected("component_field_shape"))
        );
    }

    #[test]
    fn a_slot_fragment_may_count_only_declared_collections() {
        let reg = SessionRegistry::new();
        let (_, epoch) = open_with(&reg, 1, "u", catalog_shell);
        let s = stamp(1, epoch, 2, UiCallKind::Action);
        let count = |collection: &str| {
            text_with(
                "count",
                BindRef::CollectionCount {
                    collection_id: collection.into(),
                    conditions: Vec::new(),
                },
            )
        };
        let field = text_with(
            "tab_title",
            BindRef::CollectionField {
                collection_id: "other".into(),
                id_path: path(&["__ui", "active_tab"]),
                field: "title".into(),
            },
        );
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", count("other"))
            ),
            Err(RouteError::Rejected("collection_not_declared"))
        );
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", field)
            ),
            Err(RouteError::Rejected("collection_not_declared"))
        );
        assert_eq!(
            route(
                &reg,
                Some("u"),
                Some(&s),
                slot_with(epoch, "content", count("rows"))
            ),
            Ok(1)
        );
    }

    // =========================================================================
    // i18n
    // =========================================================================

    fn table(locale: &str, text: &str) -> I18nTable {
        I18nTable {
            locale: locale.into(),
            texts: TextTable(vec![("title".into(), text.into())]),
        }
    }

    fn shipped_i18n(
        reg: &SessionRegistry,
        conn: u64,
        locale: Option<&str>,
        policy: &RoutePolicy<'_>,
    ) -> Option<I18nTable> {
        let outbox = reg.register(conn, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(conn, ADDON, "main").unwrap();
        if let Some(locale) = locale {
            reg.set_panel_context(conn, ADDON, "main", epoch, 1, locale, &[]);
        }
        let mut s = panel_shell(epoch, text("root"));
        s.i18n = Some(table("pl", "sent by the addon"));
        let st = stamp(conn, epoch, 1, UiCallKind::PanelOpen);
        route_with(reg, Some("u"), Some(&st), UiPayload::PanelShell(s), policy).unwrap();
        match drain(&outbox).pop().unwrap().payload {
            UiPayload::PanelShell(s) => s.i18n,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unstamped_shell_uses_only_the_approved_binary_client() {
        use crate::addon::bundled::{client_fixture, panel_client};
        use tentaflow_sdk_spec::protocol::ui::panel::ClientUnavailable;

        let dir = tempfile::tempdir().unwrap();
        let (db, packages) = client_fixture(dir.path());
        let render = || {
            let reg = SessionRegistry::new();
            let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
            reg.open_panel(1, ADDON, "main").unwrap();
            let client = panel_client(&db, ADDON, 7, &packages);
            let policy = RoutePolicy {
                client: client.as_ref(),
                ..RoutePolicy::default()
            };
            route_with(&reg, Some("u"), None, shell(0, text("root")), &policy).unwrap();
            let UiPayload::PanelShell(sent) = drain(&outbox).pop().unwrap().payload else {
                panic!("expected panel shell");
            };
            sent
        };
        let refused = render();
        assert_eq!(
            refused.client_unavailable,
            Some(ClientUnavailable::NotAdmitted)
        );
        assert!(refused.client.is_none());
        assert!(panel_client(&db, "server", 7, &packages).is_none());
        db.write()
            .unwrap()
            .execute(
                "UPDATE addons SET installed_bundle_hash=?1 WHERE addon_id=?2",
                rusqlite::params![packages[0].hash, ADDON],
            )
            .unwrap();
        let accepted = render();
        assert!(accepted.client_unavailable.is_none());
        let module = accepted.client.unwrap();
        assert_eq!(module.generation, 7);
        assert_eq!(module.max_memory_mb, 8, "replicated manifest declares 64");
    }

    #[test]
    fn core_overwrites_the_shell_i18n_with_the_package_table() {
        let reg = SessionRegistry::new();
        // The loader falls back to English itself (`addon::i18n`).
        let lookup = |locale: &str| match locale {
            "pl" => Some(table("pl", "Notatki")),
            _ => Some(table("en", "Notes")),
        };
        let policy = RoutePolicy {
            i18n: &lookup,
            ..RoutePolicy::default()
        };
        assert_eq!(
            shipped_i18n(&reg, 1, Some("pl"), &policy),
            Some(table("pl", "Notatki"))
        );
        assert_eq!(
            shipped_i18n(&reg, 2, Some("de"), &policy),
            Some(table("en", "Notes"))
        );
        // A panel opened without a known locale asks for English.
        assert_eq!(
            shipped_i18n(&reg, 3, None, &policy),
            Some(table("en", "Notes"))
        );
        // A package without texts leaves nothing of what the addon sent.
        assert_eq!(
            shipped_i18n(&reg, 4, Some("pl"), &RoutePolicy::default()),
            None
        );
    }

    /// The package table is read with no session lock held, once per
    /// locale per message, whether the shell goes to every tab of a user or
    /// answers one call.
    #[test]
    fn shell_texts_are_loaded_outside_the_session_lock() {
        let reg = SessionRegistry::new();
        let calls = std::cell::RefCell::new(Vec::new());
        let lookup = |locale: &str| {
            let unlocked = (1..=3)
                .filter_map(|c| reg.get(c))
                .all(|c| c.try_lock().is_some());
            calls.borrow_mut().push((locale.to_owned(), unlocked));
            Some(table(locale, "Notatki"))
        };
        let policy = RoutePolicy {
            i18n: &lookup,
            ..RoutePolicy::default()
        };
        let tabs: Vec<Arc<UiOutbox>> = (1..=2)
            .map(|conn| {
                let outbox = reg.register(conn, "u", false, SessionRegistry::test_org());
                let epoch = reg.open_panel(conn, ADDON, "main").unwrap();
                reg.set_panel_context(conn, ADDON, "main", epoch, 1, "pl", &[]);
                outbox
            })
            .collect();
        assert_eq!(
            route_with(&reg, Some("u"), None, shell(0, text("root")), &policy),
            Ok(2)
        );
        assert_eq!(
            calls.borrow().as_slice(),
            &[("pl".to_owned(), true)],
            "one load for both tabs, no lock held"
        );
        for outbox in &tabs {
            match &drain(outbox).pop().unwrap().payload {
                UiPayload::PanelShell(s) => assert_eq!(s.i18n, Some(table("pl", "Notatki"))),
                other => panic!("unexpected {other:?}"),
            }
        }

        calls.borrow_mut().clear();
        assert_eq!(
            shipped_i18n(&reg, 3, Some("de"), &policy),
            Some(table("de", "Notatki"))
        );
        assert_eq!(calls.borrow().as_slice(), &[("de".to_owned(), true)]);
    }

    /// A table that pushes the shell past one frame is refused with a stable
    /// reason before the panel records the shell; the same in a batch.
    #[test]
    fn a_shell_over_the_frame_with_its_texts_is_refused() {
        let huge = I18nTable {
            locale: "pl".into(),
            texts: TextTable(
                (0..70)
                    .map(|i| (format!("k{i}"), "x".repeat(16_000)))
                    .collect(),
            ),
        };
        let lookup = |_: &str| Some(huge.clone());
        let policy = RoutePolicy {
            i18n: &lookup,
            ..RoutePolicy::default()
        };
        let reg = SessionRegistry::new();
        let outbox = reg.register(1, "u", false, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let st = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        assert_eq!(
            route_with(
                &reg,
                Some("u"),
                Some(&st),
                shell(epoch, text("root")),
                &policy
            ),
            Err(RouteError::Rejected(SHELL_TOO_LARGE))
        );
        let batch = UiPayload::Batch(Batch {
            atomic: true,
            members: vec![
                BatchMember {
                    tag: tentaflow_sdk_spec::UiTag::PanelShell,
                    body: shell(epoch, text("root")),
                },
                BatchMember {
                    tag: tentaflow_sdk_spec::UiTag::StateSnapshot,
                    body: snapshot(epoch, vec![]),
                },
            ],
        });
        assert_eq!(
            route_with(&reg, Some("u"), Some(&st), batch, &policy),
            Err(RouteError::Rejected(SHELL_TOO_LARGE))
        );
        assert!(drain(&outbox).is_empty());
        assert!(!reg
            .get(1)
            .unwrap()
            .lock()
            .is_shell_registered(ADDON, "main"));

        // The same shell with a table that fits goes out.
        let fits = |_: &str| Some(table("pl", "Notatki"));
        let small = RoutePolicy {
            i18n: &fits,
            ..RoutePolicy::default()
        };
        assert_eq!(
            route_with(
                &reg,
                Some("u"),
                Some(&st),
                shell(epoch, text("root")),
                &small
            ),
            Ok(1)
        );
    }

    /// An admin session sees every addon when it opens a panel, so a message
    /// for an audience reaches its open panel too; the predicate gets the
    /// session's role.
    #[test]
    fn an_audience_uses_the_session_role_like_panel_open() {
        let reg = SessionRegistry::new();
        let admin = reg.register(1, "root", true, SessionRegistry::test_org());
        let epoch = reg.open_panel(1, ADDON, "main").unwrap();
        let st = stamp(1, epoch, 1, UiCallKind::PanelOpen);
        route(&reg, Some("root"), Some(&st), shell(epoch, text("root"))).unwrap();
        admin.pop_encoded().unwrap();
        let (user, _) = open_with_shell(&reg, 2, "plain");
        // Neither user's groups see the addon.
        let visible_to = |_: &str, is_admin: bool| is_admin;
        let audience = ["root".to_owned(), "plain".to_owned()];
        let policy = RoutePolicy {
            audience: Some(&audience),
            visible_to: &visible_to,
            ..RoutePolicy::default()
        };
        assert_eq!(route_with(&reg, None, None, patch(0, 0, 0), &policy), Ok(1));
        assert_eq!(drain(&admin).len(), 1);
        assert!(drain(&user).is_empty());
    }

    // =========================================================================
    // Command security validation
    // =========================================================================

    fn check_command(cmd: &Command) -> Result<(), Reject> {
        let mut caps = Capabilities {
            allowed: &default_local_actions,
            loaded: None,
        };
        validate_command(cmd, &mut caps)
    }

    #[test]
    fn command_navigate_external_requires_https() {
        assert!(check_command(&Command::NavigateExternal {
            url: "https://example.com".into(),
            target: NavigateTarget::NewTab,
        })
        .is_ok());
        assert_eq!(
            check_command(&Command::NavigateExternal {
                url: "http://evil.com".into(),
                target: NavigateTarget::NewTab,
            }),
            Err("navigate_external_not_https")
        );
    }

    #[test]
    fn command_download_filename_rules() {
        let download = |name: &str| Command::Download {
            signed_url_ref: "ref-1".into(),
            filename: name.into(),
        };
        assert!(check_command(&download("report_2026.pdf")).is_ok());
        for bad in ["", "../../etc/passwd", &"a".repeat(129)] {
            let reason = check_command(&download(bad)).unwrap_err();
            assert!(reason.starts_with("download_filename"));
            assert!(
                !reason.contains("passwd"),
                "the refusal never names the file"
            );
        }
        assert!(check_command(&Command::Focus {
            component_id: "btn-1".into()
        })
        .is_ok());
    }

    #[test]
    fn decoder_rejects_an_http_navigate_before_routing() {
        // Raw CBOR bypassing the encoder's check: `ui_render_cbor` refuses it
        // already at the typed decode.
        let variant = Command::META
            .variants
            .iter()
            .find(|v| v.rust_name == "NavigateExternal")
            .unwrap();
        let key = |name: &str| variant.fields.iter().find(|f| f.name == name).unwrap().key;
        let mut buf = Vec::new();
        {
            let mut enc = minicbor::Encoder::new(&mut buf);
            enc.array(2).unwrap();
            enc.u16(0x0140).unwrap();
            enc.map(3).unwrap();
            enc.u8(0).unwrap().u16(variant.discriminant).unwrap();
            enc.u8(key("url")).unwrap().str("http://evil.com").unwrap();
            enc.u8(key("target"))
                .unwrap()
                .u16(NavigateTarget::NewTab.number())
                .unwrap();
        }
        assert!(minicbor::decode::<UiPayload>(&buf).is_err());
    }
}

/// Runs the bundled addons' real panels through the routing checks: every
/// shell and fragment they send while their panels open and their tabs
/// switch is routed as a browser connection would receive it, and every
/// refusal is printed. Needs the addons built to wasm (the core build does
/// it), hence `#[ignore]`:
/// `cargo test -p tentaflow-core --lib bundled_panel_sweep -- --ignored --nocapture`.
#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod bundled_panel_sweep {
    use super::*;
    use crate::addon::event_bus::EventBus;
    use crate::addon::host_functions::network::NetworkConnectionManager;
    use crate::addon::oauth_refresh_guard::OAuthRefreshGuard;
    use crate::addon::permissions::PermissionChecker;
    use crate::addon::runtime::{compile_module, create_engine, create_linker, instantiate};
    use crate::addon::ui_session::LaneTicket;
    use crate::addon::{AddonCallProvenance, AddonState};
    use crate::services::org::DEFAULT_ORG_ID;
    use std::sync::Arc;
    use tentaflow_sdk_spec::protocol::ui::panel::is_persist_id;

    const USER: &str = "sweep-user";
    const CONNECTION: u64 = 0x8000_0000_0000_0001;

    /// Stands for the id [`Step::TakeIssued`] took, in action params and
    /// reopened tabs.
    const ISSUED: &str = "$issued";

    /// One thing the browser does to a panel.
    enum Step {
        Open(&'static str),
        /// A reload: the panel opened again with the page's kept `__ui`
        /// values, here the active tab, rendered in the open reply.
        Reopen(&'static str, &'static str),
        Action(&'static str, &'static str, serde_json::Value),
        /// A scalar or a record, listed in the order of its numbered fields.
        Server(&'static str, &'static str, serde_json::Value),
        /// What a browser handler bound to a state path does: takes the
        /// text the addon last wrote there (a server-issued id) for the
        /// following steps' [`ISSUED`].
        TakeIssued(&'static str),
    }

    /// `value` with [`ISSUED`] replaced by `issued` in every string.
    fn with_issued(value: &serde_json::Value, issued: &str) -> serde_json::Value {
        match value {
            serde_json::Value::String(s) => serde_json::json!(s.replace(ISSUED, issued)),
            serde_json::Value::Object(m) => serde_json::Value::Object(
                m.iter()
                    .map(|(k, v)| (k.clone(), with_issued(v, issued)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Text values a payload writes, by dotted state path.
    fn written_texts(payload: &UiPayload) -> Vec<(String, String)> {
        use tentaflow_sdk_spec::protocol::ui::bind::{PathSegment, StatePath};
        use tentaflow_sdk_spec::protocol::value::Value;
        let dotted = |p: &StatePath| {
            p.segments
                .iter()
                .map(|s| match s {
                    PathSegment::Key(k) => k.clone(),
                    PathSegment::Index(i) => i.to_string(),
                })
                .collect::<Vec<_>>()
                .join(".")
        };
        let mut out = Vec::new();
        match payload {
            UiPayload::Batch(batch) => {
                for member in &batch.members {
                    out.extend(written_texts(&member.body));
                }
            }
            UiPayload::PanelShell(shell) => {
                for e in &shell.initial_state {
                    if let Value::Text(t) = &e.value {
                        out.push((dotted(&e.path), t.clone()));
                    }
                }
            }
            UiPayload::StatePatch(patch) => {
                for op in &patch.ops {
                    if let tentaflow_sdk_spec::protocol::ui::patch::PatchOpKind::Set {
                        value: Value::Text(t),
                    } = &op.op
                    {
                        out.push((dotted(&op.path), t.clone()));
                    }
                }
            }
            _ => {}
        }
        out
    }

    struct Addon {
        dir: &'static str,
        steps: Vec<Step>,
    }

    fn addons() -> Vec<Addon> {
        use serde_json::json;
        let nav = |panel: &'static str, key: &str, tab: &str| {
            Step::Action(panel, "panel-navigate", json!({ key: tab }))
        };
        vec![
            Addon {
                dir: "contacts",
                steps: std::iter::once(Step::Open("main"))
                    .chain(
                        [
                            "all",
                            "companies",
                            "persons",
                            "relationship-map",
                            "smart-lists",
                        ]
                        .into_iter()
                        .map(|t| nav("main", "panel_id", t)),
                    )
                    .collect(),
            },
            Addon {
                dir: "rag",
                steps: std::iter::once(Step::Open("main"))
                    .chain(
                        ["documents", "chat", "graph", "conflicts"]
                            .into_iter()
                            .map(|t| nav("main", "item_id", t)),
                    )
                    .collect(),
            },
            Addon {
                dir: "sdk-showcase",
                // Its tabs are shell templates switched in the browser, so
                // there is no navigation call: the shell carries all of them.
                steps: [
                    Step::Open("main"),
                    Step::Action("main", "increment", json!({})),
                    Step::Action("main", "refresh", json!({ "__ui.tab": "data" })),
                    Step::Action("main", "run-kv-demo", json!({})),
                ]
                .into_iter()
                // The N2 demo. `n2-slow` is left out: this sweep runs
                // without the lane deadline, so it would only wait 3 s.
                .chain([
                    Step::Open("n2"),
                    Step::Action(
                        "n2",
                        "n2-row-touch",
                        json!({ "id": "row-00042", "index": 42 }),
                    ),
                    Step::Action("n2", "n2-row-touch", json!({ "id": "row-05000" })),
                    Step::Action("n2", "n2-rows-remove", json!({})),
                    Step::Action("n2", "n2-rows-restore", json!({})),
                    Step::Action("n2", "n2-rows-reload", json!({})),
                    Step::Action("n2", "n2-fast", json!({ "__ui.tree_selected": "panels" })),
                ])
                .collect(),
            },
            Addon {
                dir: "tentavision",
                steps: std::iter::once(Step::Open("overview"))
                    .chain(
                        [
                            "live",
                            "recordings",
                            "cameras",
                            "alarms",
                            "search",
                            "profiles",
                            "reid",
                            "models",
                            "zones",
                            "audit",
                            "evidence",
                            "settings",
                            "onboarding",
                            "bindings",
                        ]
                        .into_iter()
                        .map(|t| nav("overview", "panel_id", t)),
                    )
                    .collect(),
            },
            Addon {
                dir: "notes",
                // The workspace: a note created under the id the panel issued
                // (a wiki-link target, created with its title: the text lives
                // in the note's collaborative document, which no action
                // writes), its context panel, the words search, the graph
                // tab, the trash and a reload restoring the note in its tab
                // and the graph tab.
                steps: vec![
                    Step::Open("main"),
                    Step::TakeIssued("ws.new_id"),
                    Step::Action(
                        "main",
                        "new_note",
                        json!({ "__ui.active_tab": ISSUED, "__ui.link_title": "Plan" }),
                    ),
                    Step::Server("main", "note_ctx", json!(ISSUED)),
                    Step::Server("main", "set_pinned", json!([ISSUED, false])),
                    Step::Action("main", "links_refresh", json!({ "note_id": ISSUED })),
                    Step::Server("main", "fts_search", json!("plan")),
                    Step::Action("main", "graph_refresh", json!({ "__ui.g_org": true })),
                    Step::Action("main", "graph_select", json!({ "node_id": "n:$issued" })),
                    Step::Server(
                        "main",
                        "dialog_submit",
                        json!(["folder_new", "", "Work", ""]),
                    ),
                    Step::Server("main", "trash_note", json!(ISSUED)),
                    Step::Server("main", "restore_note", json!(ISSUED)),
                    Step::Reopen("main", ISSUED),
                    Step::Reopen("main", "graph"),
                ],
            },
        ]
    }

    fn database() -> crate::db::DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("open in-memory DB");
        conn.execute_batch("PRAGMA foreign_keys=ON;")
            .expect("pragmas");
        crate::db::migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    struct Guest {
        store: wasmtime::Store<AddonState>,
        instance: wasmtime::Instance,
        sent: Arc<parking_lot::Mutex<Vec<Vec<u8>>>>,
    }

    fn boot(addon_id: &str, wasm: &[u8], mut manifest: crate::addon::AddonManifest) -> Guest {
        let db = database();
        let notes = manifest.addon_id == "notes";
        let permission_checker = Arc::new(PermissionChecker::new(db.clone()));
        if notes {
            // A reservation is signed with the node-local key and bound to the
            // opening user. The action must see that same identity and store.
            db.write()
                .expect("core db")
                .execute(
                    "INSERT INTO user_accounts (id, username, password_hash, display_name, role)
                     VALUES (?1, ?1, '', ?1, 'admin')",
                    [USER],
                )
                .expect("sweep user");
            crate::services::org::repo::add_membership(
                &db,
                DEFAULT_ORG_ID,
                USER,
                "role-org-admin",
                "system",
            )
            .expect("sweep membership");
            permission_checker.refresh_all();
            manifest.addon_id = addon_id.to_owned();
            crate::addon::lifecycle::prepare_org_sql_storage(
                &manifest,
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("addons/notes"),
                &db,
                DEFAULT_ORG_ID,
            )
            .expect("notes storage");
        }
        let mut permissions: Vec<String> = manifest
            .declared_permissions
            .iter()
            .map(|p| p.id.clone())
            .collect();
        permissions.push("ui".into());
        let state = AddonState {
            addon_id: addon_id.to_owned(),
            instance_id: format!("{addon_id}-sweep"),
            user_id: notes.then(|| USER.to_owned()),
            org_id: notes.then(|| DEFAULT_ORG_ID.to_owned()),
            db,
            permissions,
            event_bus: Arc::new(EventBus::new()),
            permission_checker,
            fuel_consumed: 0,
            is_system_call: !notes,
            call_provenance: AddonCallProvenance::addon(),
            rate_limiter: None,
            net_manager: Arc::new(parking_lot::Mutex::new(NetworkConnectionManager::new())),
            settings_cipher: Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32])),
            manifest: Arc::new(manifest),
            memory_limit: 256 * 1024 * 1024,
            router: None,
            oauth_refresh_guard: Arc::new(OAuthRefreshGuard::new()),
            wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
        };
        let engine = create_engine().expect("engine");
        let module = compile_module(&engine, wasm).expect("compile");
        let mut store = wasmtime::Store::new(&engine, state);
        store.set_fuel(u64::MAX / 4).expect("fuel");
        store.epoch_deadline_trap();
        store.set_epoch_deadline(u64::MAX / 4);
        let mut linker = create_linker(&engine);
        crate::addon::host_functions::register_host_functions(&mut linker).expect("host fns");

        // The real host function would route straight away; the sweep keeps
        // the bytes and routes them itself, against its own registry.
        let sent = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = sent.clone();
        linker.allow_shadowing(true);
        linker
            .func_wrap(
                "tentaflow",
                "ui_render_cbor",
                move |mut caller: wasmtime::Caller<'_, AddonState>, ptr: i32, len: i32| -> i32 {
                    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return ABI_ERR_OPERATION;
                    };
                    let data = memory.data(&caller);
                    let (start, end) = (ptr as usize, ptr as usize + len as usize);
                    match data.get(start..end) {
                        Some(bytes) => {
                            sink.lock().push(bytes.to_vec());
                            ABI_OK
                        }
                        None => ABI_ERR_OPERATION,
                    }
                },
            )
            .expect("shadow ui_render_cbor");
        let instance = instantiate(&linker, &mut store, &module).expect("instantiate");
        let mut guest = Guest {
            store,
            instance,
            sent,
        };
        for export in ["_initialize", "on_start"] {
            if let Some(f) = guest.instance.get_func(&mut guest.store, export) {
                let mut results = vec![wasmtime::Val::I32(0); f.ty(&guest.store).results().len()];
                if let Err(e) = f.call(&mut guest.store, &[], &mut results) {
                    println!("  {addon_id}: {export} failed: {e}");
                }
            }
        }
        guest
    }

    fn put(guest: &mut Guest, bytes: &[u8]) -> i32 {
        let alloc = guest
            .instance
            .get_typed_func::<i32, i32>(&mut guest.store, "alloc")
            .expect("alloc export");
        let ptr = alloc
            .call(&mut guest.store, bytes.len().max(1) as i32)
            .expect("alloc");
        let memory = guest
            .instance
            .get_memory(&mut guest.store, "memory")
            .expect("memory");
        memory.data_mut(&mut guest.store)[ptr as usize..ptr as usize + bytes.len()]
            .copy_from_slice(bytes);
        ptr
    }

    /// Opens a panel the way `AddonManager::call_panel_open` does: the one
    /// export shape, `(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len)`, with
    /// the browser's context (here a fresh tab holding no collection; with
    /// `active_tab`, a page that kept that tab active).
    fn open(
        guest: &mut Guest,
        panel: &str,
        epoch: u64,
        active_tab: Option<&str>,
    ) -> Result<(), String> {
        let ptr = put(guest, panel.as_bytes());
        let len = panel.len() as i32;
        let on_panel_open = guest
            .instance
            .get_typed_func::<(i32, i32, i64, i32, i32), i32>(&mut guest.store, "on_panel_open")
            .map_err(|e| format!("panel_open_signature_unsupported: {e}"))?;
        let ctx = tentaflow_sdk_spec::protocol::ui::panel::PanelOpenContext {
            user_id: USER.to_owned(),
            locale: "pl".into(),
            theme: "light".into(),
            viewport: tentaflow_sdk_spec::protocol::ui::panel::Viewport {
                width_px: 1280,
                height_px: 800,
                density: 1.0,
            },
            deep_link: None,
            prefers_reduced_motion: false,
            prefers_high_contrast: false,
            assigned_epoch: epoch,
            collection_cursors: Vec::new(),
            ui_state: active_tab
                .map(|id| {
                    vec![tentaflow_sdk_spec::protocol::ui::slot::StateEntry {
                        path: StatePath::new(vec![
                            PathSegment::Key("__ui".into()),
                            PathSegment::Key("active_tab".into()),
                        ]),
                        value: tentaflow_sdk_spec::protocol::value::Value::Text(id.to_owned()),
                    }]
                })
                .unwrap_or_default(),
        };
        let bytes = minicbor::to_vec(&ctx).map_err(|e| e.to_string())?;
        let ctx_ptr = put(guest, &bytes);
        on_panel_open
            .call(
                &mut guest.store,
                (ptr, len, epoch as i64, ctx_ptr, bytes.len() as i32),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn action(
        guest: &mut Guest,
        panel: &str,
        action: &str,
        mut params: serde_json::Value,
        epoch: u64,
    ) -> Result<(), String> {
        params["__panel_epoch"] = serde_json::json!(epoch);
        let request = crate::addon::tool_request_bytes(
            &format!("ui.{panel}.{action}"),
            crate::addon::tool_params_from_json(&params).expect("object params"),
            USER,
            None,
        )
        .expect("request cbor");
        let input = put(guest, &request);
        let cap = 1 << 20;
        let out = put(guest, &vec![0u8; cap]);
        let out_len = put(guest, &[0u8; 4]);
        let f = guest
            .instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut guest.store, "on_request")
            .map_err(|e| e.to_string())?;
        f.call(
            &mut guest.store,
            (input, request.len() as i32, out, cap as i32, out_len),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    fn server(
        guest: &mut Guest,
        name: &str,
        params: &serde_json::Value,
        issued: &str,
        panel: &tentaflow_ui_validate_wasm::ClientPanel,
    ) {
        use tentaflow_sdk_spec::protocol::ui::client_module::ServerFnResult;
        use tentaflow_sdk_spec::protocol::value::Value;
        let scalar = |v: &serde_json::Value| match v {
            serde_json::Value::Bool(b) => Value::Bool(*b),
            serde_json::Value::String(s) => Value::Text(s.replace(ISSUED, issued)),
            _ => panic!("unexpected server argument {v}"),
        };
        let value = match params {
            serde_json::Value::Array(fields) => Value::Map(
                fields
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (Value::U64(i as u64), scalar(v)))
                    .collect(),
            ),
            v => scalar(v),
        };
        let args = minicbor::to_vec(value).unwrap();
        let ptr = put(guest, &args);
        let out = put(guest, &[0; 65536]);
        let len = put(guest, &[0; 4]);
        let f = guest
            .instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(
                &mut guest.store,
                &format!("tf_srv__{name}"),
            )
            .unwrap();
        let rc = f
            .call(&mut guest.store, (ptr, args.len() as i32, out, 65536, len))
            .unwrap();
        assert_eq!(rc, 0, "{name}");
        let memory = guest
            .instance
            .get_memory(&mut guest.store, "memory")
            .unwrap();
        let data = memory.data(&guest.store);
        let len = u32::from_le_bytes(data[len as usize..][..4].try_into().unwrap());
        let reply = &data[out as usize..][..len as usize];
        tentaflow_sdk_spec::validate_canonical(reply).expect("Core accepts this server reply");
        if name == "note_ctx" {
            let result: ServerFnResult<tentaflow_sdk_spec::Component> =
                minicbor::decode(reply).unwrap();
            let ServerFnResult::Ok(fragment) = result else {
                panic!("note_ctx failed: {result:?}");
            };
            panel.check_fragment("ws-ed-meta-ctx", &fragment).unwrap();
            return;
        }
        let result: ServerFnResult = minicbor::decode(reply).unwrap();
        if let ServerFnResult::Err(e) = result {
            panic!("{name} failed: {e:?}");
        }
        if name == "set_pinned" {
            use tentaflow_sdk_spec::protocol::ui::client_module::{AUTH_REPLAY_ALLOW, AUTH_REPLAY_DENY};
            // Reuse the same pooled instance. Replay must consult this call's
            // identity even though the previous call was by the owner.
            let auth = guest
                .instance
                .get_typed_func::<(i32, i32), i32>(&mut guest.store, "tf_auth__set_pinned")
                .unwrap();
            guest
                .store
                .data_mut()
                .call_provenance
                .ui
                .as_mut()
                .unwrap()
                .kind = UiCallKind::AuthReplay;
            for (user, expected) in [(USER, AUTH_REPLAY_ALLOW), ("other", AUTH_REPLAY_DENY)] {
                guest.store.data_mut().user_id = Some(user.into());
                assert_eq!(
                    auth.call(&mut guest.store, (ptr, args.len() as i32))
                        .unwrap(),
                    expected
                );
            }
            guest.store.data_mut().user_id = Some(USER.into());
        }
    }

    fn stamp(
        panel: &str,
        epoch: u64,
        intent: u64,
        kind: UiCallKind,
        action: Option<&str>,
    ) -> UiCallStamp {
        UiCallStamp {
            connection_id: CONNECTION,
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            panel_id: panel.to_owned(),
            panel_epoch: epoch,
            intent,
            kind,
            lane: ActionLane::Serial,
            supersede_key: action.map(|id| crate::addon::ui_session::SupersedeKey::Action(id.to_owned())),
            ticket: LaneTicket::new(),
        }
    }

    #[test]
    #[ignore = "needs the bundled addons built to wasm"]
    fn bundled_panels_pass_the_routing_checks() {
        crate::addon::fs_sandbox::with_tmp_home(sweep);
    }

    fn sweep() {
        // Host functions of some addons (TentaVision's camera calls) run on
        // the Tokio runtime the addon manager lives in.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let _runtime = runtime.enter();
        let addons_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("addons");
        let mut refusals: Vec<String> = Vec::new();
        for addon in addons() {
            let manifest_text =
                std::fs::read_to_string(addons_dir.join(addon.dir).join("manifest.toml"))
                    .expect("manifest");
            let manifest = crate::addon::lifecycle::parse_manifest_toml(&manifest_text)
                .expect("manifest parses");
            let allowed_kinds =
                approved_local_kinds(manifest.local_capabilities.as_deref(), |_| false);
            let wasm = crate::addon::bundled::BUNDLED_ADDONS
                .iter()
                .find(|b| b.id == addon.dir)
                .expect("addon wasm built")
                .wasm_bytes;
            let notes = addon.dir == "notes";
            let addon_id = if notes {
                crate::addon::fs_sandbox::unique_test_addon_id("notes-sweep")
            } else {
                format!("{}-sweep", addon.dir)
            };
            let mut guest = boot(&addon_id, wasm, manifest);

            let registry = SessionRegistry::new();
            let _outbox = registry.register(CONNECTION, USER, false, SessionRegistry::test_org());
            if notes {
                let manifest = &guest.store.data().manifest;
                let decl = Arc::new(manifest.collab_store.clone().expect("store"));
                crate::collab::global().register_connection(CONNECTION, USER);
                crate::collab::global().attach_browser(
                    CONNECTION,
                    registry.opens(CONNECTION).expect("panel mirror"),
                    Arc::new(move |_, _| Ok((decl.clone(), DEFAULT_ORG_ID.into(), None))),
                    Arc::new(|| Some(DEFAULT_ORG_ID.into())),
                );
            }
            let client = notes.then(|| {
                let packages = crate::addon::bundled::local_packages();
                let package = packages.iter().find(|p| p.addon.id == addon.dir).unwrap();
                let db = &guest.store.data().db;
                db.write()
                    .unwrap()
                    .execute(
                        "INSERT INTO addons (addon_id, name, version, package_id, package_version,
                     is_enabled, installed_bundle_hash, manifest_json)
                     VALUES (?1, ?2, ?3, ?2, ?3, 1, ?4, ?5)",
                        rusqlite::params![
                            addon_id,
                            addon.dir,
                            guest.store.data().manifest.version,
                            package.hash,
                            manifest_text
                        ],
                    )
                    .unwrap();
                let reference = crate::addon::bundled::panel_client(db, &addon_id, 1, packages)
                    .expect("Notes client declared")
                    .expect("Notes client admitted");
                Ok(reference)
            });
            let allowed = || allowed_kinds.clone();
            let unavailable =
                Err(tentaflow_sdk_spec::protocol::ui::panel::ClientUnavailable::NotAdmitted);

            let mut epochs: HashMap<&str, u64> = HashMap::new();
            let (mut messages, mut delivered) = (0usize, 0usize);
            // Text writes of the latest step, and the issued id in use.
            let mut written: Vec<(String, String)> = Vec::new();
            let mut issued = String::new();
            let mut client_panel = None;
            for (intent, step) in addon.steps.iter().enumerate() {
                let intent = intent as u64 + 1;
                let policy = RoutePolicy {
                    allowed_local_actions: &allowed,
                    client: if notes && matches!(step, Step::Reopen(_, ISSUED)) {
                        Some(&unavailable)
                    } else {
                        client.as_ref()
                    },
                    ..RoutePolicy::default()
                };
                let (label, call_stamp, outcome) = match step {
                    Step::TakeIssued(path) => {
                        issued = written
                            .iter()
                            .rev()
                            .find(|(p, _)| p == path)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_else(|| panic!("{}: nothing written to {path}", addon.dir));
                        assert!(is_persist_id(&issued), "invalid reservation at {path}");
                        continue;
                    }
                    Step::Open(panel) => {
                        let epoch = registry
                            .open_panel(CONNECTION, &addon_id, panel)
                            .expect("open panel");
                        epochs.insert(panel, epoch);
                        let s = stamp(panel, epoch, intent, UiCallKind::PanelOpen, None);
                        (
                            format!("open {panel}"),
                            s,
                            open(&mut guest, panel, epoch, None),
                        )
                    }
                    Step::Reopen(panel, active_tab) => {
                        let epoch = registry
                            .open_panel(CONNECTION, &addon_id, panel)
                            .expect("open panel");
                        epochs.insert(panel, epoch);
                        let s = stamp(panel, epoch, intent, UiCallKind::PanelOpen, None);
                        let tab = active_tab.replace(ISSUED, &issued);
                        let outcome = open(&mut guest, panel, epoch, Some(&tab));
                        (format!("reopen {panel} on {tab}"), s, outcome)
                    }
                    Step::Server(panel, name, params) => {
                        let mut s =
                            stamp(panel, epochs[panel], intent, UiCallKind::ServerCall, None);
                        s.supersede_key = Some(crate::addon::ui_session::SupersedeKey::ServerFn(
                            (*name).into(),
                        ));
                        if matches!(*name, "note_ctx" | "fts_search") {
                            s.lane = ActionLane::Latest;
                        }
                        guest.store.data_mut().call_provenance = AddonCallProvenance::ui(s.clone());
                        server(
                            &mut guest,
                            name,
                            params,
                            &issued,
                            client_panel.as_ref().expect("admitted client shell"),
                        );
                        (format!("{panel}.{name}"), s, Ok(()))
                    }
                    Step::Action(panel, id, params) => {
                        let epoch = epochs[panel];
                        let s = stamp(panel, epoch, intent, UiCallKind::Action, Some(*id));
                        if notes {
                            guest.store.data_mut().call_provenance =
                                AddonCallProvenance::ui(s.clone());
                        }
                        let params = with_issued(params, &issued);
                        let label = format!("{panel}.{id} {params}");
                        let outcome = action(&mut guest, panel, id, params, epoch);
                        (label, s, outcome)
                    }
                };
                if let Err(e) = outcome {
                    println!("  {}: {label}: guest call failed: {e}", addon.dir);
                }
                let sent: Vec<Vec<u8>> = std::mem::take(&mut *guest.sent.lock());
                written.clear();
                let mut shell_accepted = false;
                for bytes in sent {
                    messages += 1;
                    let payload: UiPayload = match minicbor::decode(&bytes) {
                        Ok(p) => p,
                        Err(e) => {
                            refusals.push(format!("{} | {label} | undecodable: {e}", addon.dir));
                            continue;
                        }
                    };
                    let tag = payload.tag().as_u16();
                    let is_shell = matches!(payload, UiPayload::PanelShell(_));
                    written.extend(written_texts(&payload));
                    // The meta row must pass using the shell alone, even when
                    // the server could not supply a context fragment.
                    if let UiPayload::PanelShell(shell) = &payload {
                        client_panel = policy.client.and_then(|m| m.as_ref().ok()).map(|m| {
                            let mut panel = tentaflow_ui_validate_wasm::ClientPanel::new(
                                addon_id.clone(),
                                shell.panel_id.clone(),
                                shell.panel_epoch,
                                m.client_fns.clone(),
                                m.local_caps
                                    .iter()
                                    .map(|&v| u16::try_from(v).unwrap())
                                    .collect(),
                            );
                            panel.absorb_shell(shell);
                            panel
                        });
                    }
                    // The walker's own error names the component; routing
                    // reports only the stable kind.
                    let detail = match &payload {
                        UiPayload::PanelShell(shell) => validate_shell_tree(shell).err(),
                        UiPayload::SlotContent(slot) => {
                            validate_tree(&slot.fragment, TreeScope::Panel).err()
                        }
                        _ => None,
                    }
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default();
                    match route_ui_payload(
                        &registry,
                        &addon_id,
                        Some(USER),
                        Some(&call_stamp),
                        CompletionMark::now(),
                        call_stamp.ticket.call(),
                        payload,
                        &policy,
                    ) {
                        Ok(_) => {
                            delivered += 1;
                            shell_accepted |= is_shell;
                        }
                        Err(e) => refusals.push(format!(
                            "{} | {label} | tag=0x{tag:04x} bytes={} | {e:?}{detail}",
                            addon.dir,
                            bytes.len()
                        )),
                    }
                }
                // Every panel a step opens reaches the user: a shell Core
                // refuses (the sdk-showcase main shell, the reopened note)
                // fails here instead of only in the printed refusals.
                if matches!(step, Step::Open(_) | Step::Reopen(..)) {
                    assert!(
                        shell_accepted,
                        "{}: {label}: no PanelShell accepted: {refusals:?}",
                        addon.dir
                    );
                }
                if matches!(step, Step::Action(_, "new_note", _)) {
                    // A routed error message must not pass for a successful
                    // creation. Rotation is published only with the handle.
                    assert!(
                        written.iter().any(|(path, id)| path == "ws.new_id"
                            && id != &issued
                            && is_persist_id(id)),
                        "{label}: no new reservation"
                    );
                }
            }
            println!("{}: {messages} messages, {delivered} accepted", addon.dir);
            if notes {
                crate::collab::global().drop_connection(CONNECTION);
                crate::addon::storage_sql::close_addon_db(DEFAULT_ORG_ID, &addon_id);
                assert!(refusals.is_empty(), "{refusals:?}");
            }
            for refusal in refusals.drain(..) {
                println!("  refused: {refusal}");
            }
            assert!(messages > 0, "{} sent nothing", addon.dir);
        }
    }
}
