// =============================================================================
// File: dispatch/ui_channel.rs
// Browser side of the addon UI channel. A `UiChannelCbor` frame (PanelOpen,
// PanelClose, PanelReady, Action) is taken off the socket before the generic
// dispatcher, checked against the connection's UI session and handed to the
// panel's execution lane. Every answer - shell, slots, state, ActionAck,
// PanelError - goes back only through the connection's ordered UI outbox.
// Example:
//   ui_channel::handle_ui_frame(&state, ui_lanes::global(), &caller, intent, &cbor)?;
// =============================================================================

use std::sync::Arc;
use std::time::Instant;

use minicbor::Decode;
use tentaflow_protocol::ProtocolError;
use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::action::{Action, ActionAck, ActionStatus};
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::protocol::ui::panel::{PanelError, PanelOpen, PanelReady};
use tentaflow_sdk_spec::protocol::value::Value as SpecValue;
use tentaflow_sdk_spec::protocol::value_json::{json_to_value, JsonError};
use tentaflow_sdk_spec::validate_canonical;
use tentaflow_sdk_spec::{ErrorCode, UiPayload};

use super::state::AppState;
use super::ui_lanes::{self, LaneJob, LaneKey, Rejection, UiLanes};
use crate::addon::ui_session::{
    is_host_reserved_param, session_sees_addon, EnqueueOutcome, LaneTicket, OutboxItem,
    SessionError, SessionRegistry, UiCallKind, UiCallStamp, HOST_COMPLETION_PARAM,
};
use crate::addon::ui_stream::StreamCompletion;
use crate::addon::CallDeadlineExceeded;

/// Runs a blocking section (synchronous WASM addon call) without starving the
/// async runtime. On a multi-threaded tokio worker it yields via
/// `block_in_place` - other tasks migrate to a replacement worker, so one cold
/// addon start no longer parks a worker and stalls unrelated requests.
/// Off-runtime (unit tests) or on a current-thread runtime it runs inline
/// (block_in_place would panic there).
pub(crate) fn run_blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h)
            if matches!(
                h.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) =>
        {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// Retry hint of a `RateLimited` ack: about one handler run.
const RATE_LIMIT_RETRY_MS: u32 = 250;

/// `PanelError.message` limit (§6.2).
const PANEL_ERROR_MESSAGE_MAX: usize = 256;

/// The authenticated connection a UI frame came from.
#[derive(Debug, Clone)]
pub(crate) struct UiCaller {
    pub connection_id: u64,
    pub user_id: String,
    /// Org of the session; an addon instance started for the panel must
    /// carry it, or org-scoped host calls (document upload) find no instance.
    pub org_id: Option<String>,
    /// The session's role is `admin`: like the launcher, an admin opens
    /// addons hidden from their groups.
    pub is_admin: bool,
}

/// Handles one browser UI frame. `intent` is the frame's transport
/// correlation id. Only a frame that is not a UI request at all (malformed,
/// an addon-only tag, no UI session) is a protocol error; everything else is
/// answered through the outbox.
pub(crate) fn handle_ui_frame(
    state: &Arc<AppState>,
    lanes: &Arc<UiLanes>,
    caller: &UiCaller,
    intent: u64,
    cbor: &[u8],
) -> Result<(), ProtocolError> {
    validate_canonical(cbor).map_err(|e| {
        ProtocolError::bad_request(format!("non-canonical CBOR in UiChannelCbor: {e}"))
    })?;
    let payload = UiPayload::decode(&mut minicbor::Decoder::new(cbor), &mut ())
        .map_err(|e| ProtocolError::bad_request(format!("CBOR decode error: {e}")))?;

    match payload {
        UiPayload::PanelOpen(open) => submit_panel_open(state, lanes, caller, intent, open),
        UiPayload::PanelClose(close) => {
            // A close for a panel or epoch this connection no longer has is
            // a page catching up with a reset or reconnect: nothing to do.
            state.ui_sessions.close_panel(
                caller.connection_id,
                &close.addon_id,
                &close.panel_id,
                close.panel_epoch,
            );
            Ok(())
        }
        UiPayload::PanelReady(ready) => {
            note_panel_ready(&state.ui_sessions, caller, &ready);
            Ok(())
        }
        UiPayload::Action(action) => submit_action(state, lanes, caller, intent, action),
        other => Err(ProtocolError::bad_request(format!(
            "tag 0x{:04X} is addon->frontend only and cannot be sent from the browser",
            other.tag().as_u16()
        ))),
    }
}

/// Queues a message for one connection, cleaning up after an overflow reset.
fn push(registry: &SessionRegistry, connection_id: u64, item: OutboxItem, completes: Option<u64>) {
    let Some(connection) = registry.get(connection_id) else {
        return;
    };
    let outcome = {
        let mut session = connection.lock();
        if let Some(intent) = completes {
            session.complete_intent(intent);
        }
        session.enqueue(item)
    };
    if let EnqueueOutcome::Overflowed(closed) = outcome {
        registry.release_closed(closed);
    }
}

// =============================================================================
// PanelOpen
// =============================================================================

/// Whether the caller may open panels of `addon_id`: the addon is installed
/// and enabled, and visible to the user the same way the launcher filters its
/// tiles (admins see every addon). Actions need a panel open under its
/// current epoch, so this gate covers them as well.
fn may_open_addon(state: &AppState, caller: &UiCaller, addon_id: &str) -> bool {
    match crate::db::repository::get_addon(&state.db, addon_id) {
        Ok(Some(addon)) if addon.is_enabled => {}
        Ok(_) => return false,
        Err(e) => {
            tracing::warn!(addon = %addon_id, error = %e, "panel open: addon lookup failed");
            return false;
        }
    }
    session_sees_addon(&state.db, addon_id, &caller.user_id, caller.is_admin)
}

/// Refuses a PanelOpen before any panel exists for it.
fn refuse_panel_open(
    registry: &SessionRegistry,
    connection_id: u64,
    open: &PanelOpen,
    intent: u64,
    code: ErrorCode,
    message: &str,
) {
    push(
        registry,
        connection_id,
        OutboxItem {
            payload: UiPayload::PanelError(PanelError {
                addon_id: open.addon_id.clone(),
                panel_id: open.panel_id.clone(),
                code,
                message: message.to_owned(),
            }),
            correlation_id: Some(intent),
            basis_seq: Some(intent),
        },
        Some(intent),
    );
}

fn submit_panel_open(
    state: &Arc<AppState>,
    lanes: &Arc<UiLanes>,
    caller: &UiCaller,
    intent: u64,
    open: PanelOpen,
) -> Result<(), ProtocolError> {
    if state.ui_sessions.get(caller.connection_id).is_none() {
        return Err(ProtocolError::bad_request(
            "no UI session on this connection",
        ));
    }
    // A missing, disabled and hidden addon get the same answer, so the page
    // learns nothing about addons it may not see.
    if !may_open_addon(state, caller, &open.addon_id) {
        tracing::debug!(addon = %open.addon_id, conn_id = caller.connection_id, "PanelOpen refused");
        refuse_panel_open(
            &state.ui_sessions,
            caller.connection_id,
            &open,
            intent,
            ErrorCode::UnknownPanel,
            "panel not available",
        );
        return Ok(());
    }
    // The session and epoch exist from this moment, so a close or a second
    // open sent before the addon answered already refers to them.
    let epoch =
        match state
            .ui_sessions
            .open_panel(caller.connection_id, &open.addon_id, &open.panel_id)
        {
            Ok(epoch) => epoch,
            Err(SessionError::TooManyPanels { .. }) => {
                refuse_panel_open(
                    &state.ui_sessions,
                    caller.connection_id,
                    &open,
                    intent,
                    ErrorCode::RateLimited,
                    "too many open panels",
                );
                return Ok(());
            }
            Err(e) => return Err(ProtocolError::bad_request(e.to_string())),
        };
    // Recorded before the addon runs, so the shell it renders gets the texts
    // of the page's language. The i18n loader validates the tag and falls
    // back to English for anything it does not know.
    state.ui_sessions.set_panel_locale(
        caller.connection_id,
        &open.addon_id,
        &open.panel_id,
        epoch,
        &open.ctx.locale,
    );
    tracing::debug!(
        addon = %open.addon_id,
        panel = %open.panel_id,
        conn_id = caller.connection_id,
        epoch,
        "PanelOpen"
    );

    let ticket = LaneTicket::new();
    let stamp = UiCallStamp {
        connection_id: caller.connection_id,
        panel_id: open.panel_id.clone(),
        panel_epoch: epoch,
        intent,
        kind: UiCallKind::PanelOpen,
        lane: ActionLane::Serial,
        action_id: None,
        ticket: Arc::clone(&ticket),
    };
    let key = LaneKey {
        addon_id: open.addon_id.clone(),
        user_id: caller.user_id.clone(),
        panel_id: open.panel_id.clone(),
    };
    let (run_state, reject_state) = (Arc::clone(state), Arc::clone(state));
    let run_caller = caller.clone();
    let (addon_id, panel_id) = (open.addon_id.clone(), open.panel_id.clone());
    let connection_id = caller.connection_id;
    lanes.submit(
        key,
        LaneJob {
            connection_id,
            action_id: None,
            lane: ActionLane::Serial,
            host_only: false,
            ticket,
            run: Box::new(move || run_panel_open(&run_state, &run_caller, &open, stamp)),
            reject: Box::new(move |why| {
                let (code, message) = match why {
                    Rejection::RateLimited => (ErrorCode::RateLimited, "panel lane is full"),
                    Rejection::Superseded | Rejection::Unavailable => {
                        (ErrorCode::InternalError, "panel open could not run")
                    }
                };
                fail_panel_open(
                    &reject_state.ui_sessions,
                    connection_id,
                    &addon_id,
                    &panel_id,
                    epoch,
                    intent,
                    code,
                    message,
                );
            }),
        },
    );
    Ok(())
}

/// Tells the page its open failed and forgets the panel.
#[allow(clippy::too_many_arguments)]
fn fail_panel_open(
    registry: &SessionRegistry,
    connection_id: u64,
    addon_id: &str,
    panel_id: &str,
    epoch: u64,
    intent: u64,
    code: ErrorCode,
    message: &str,
) {
    // The error is queued before the panel closes, so it still reaches a page
    // whose panel is gone by the time the socket writes it.
    let mut message = message.to_owned();
    if message.len() > PANEL_ERROR_MESSAGE_MAX {
        let mut cut = PANEL_ERROR_MESSAGE_MAX;
        while !message.is_char_boundary(cut) {
            cut -= 1;
        }
        message.truncate(cut);
    }
    push(
        registry,
        connection_id,
        OutboxItem {
            payload: UiPayload::PanelError(PanelError {
                addon_id: addon_id.to_owned(),
                panel_id: panel_id.to_owned(),
                code,
                message,
            }),
            correlation_id: Some(intent),
            basis_seq: Some(intent),
        },
        Some(intent),
    );
    registry.close_panel(connection_id, addon_id, panel_id, epoch);
}

/// Lane job of a PanelOpen: start the addon if needed and let it render the
/// panel for this connection.
fn run_panel_open(state: &AppState, caller: &UiCaller, open: &PanelOpen, stamp: UiCallStamp) {
    let (epoch, intent) = (stamp.panel_epoch, stamp.intent);
    let started = Instant::now();
    let outcome = open_in_addon(state, caller, open, stamp.clone());
    ui_lanes::record_handler_duration(
        "ui_panel_open",
        &open.addon_id,
        "panel_open",
        started.elapsed(),
    );
    if stamp.ticket.is_superseded() {
        // The connection went away while the addon rendered.
        return;
    }
    let failure = match outcome {
        Err(message) => Some(message),
        Ok(()) => {
            let shell = state
                .ui_sessions
                .get(caller.connection_id)
                .is_some_and(|c| c.lock().is_shell_registered(&open.addon_id, &open.panel_id));
            // An addon that rendered no shell would leave a blank panel.
            (!shell).then(|| {
                format!(
                    "addon '{}' opened panel '{}' but rendered no shell",
                    open.addon_id, open.panel_id
                )
            })
        }
    };
    match failure {
        Some(message) => {
            tracing::warn!(addon = %open.addon_id, panel = %open.panel_id, "panel open failed: {message}");
            fail_panel_open(
                &state.ui_sessions,
                caller.connection_id,
                &open.addon_id,
                &open.panel_id,
                epoch,
                intent,
                ErrorCode::InternalError,
                &message,
            );
        }
        None => {
            if let Some(connection) = state.ui_sessions.get(caller.connection_id) {
                connection.lock().complete_intent(intent);
            }
        }
    }
}

fn open_in_addon(
    state: &AppState,
    caller: &UiCaller,
    open: &PanelOpen,
    stamp: UiCallStamp,
) -> Result<(), String> {
    let addon_mgr = state
        .addon_manager
        .as_ref()
        .ok_or_else(|| "addon manager not configured".to_owned())?;
    let user_id = Some(caller.user_id.clone());
    let epoch = stamp.panel_epoch;
    let start = || {
        addon_mgr
            .start_addon(&open.addon_id, user_id.clone(), caller.org_id.clone())
            .map_err(|e| match e.downcast_ref::<crate::addon::AddonWireRevRefused>() {
                // The page localizes this one by its stable prefix.
                Some(refused) => refused.to_string(),
                None => format!("failed to start addon '{}': {e}", open.addon_id),
            })
    };

    if addon_mgr.has_running_instance(&open.addon_id) {
        let opened = addon_mgr.call_panel_open(
            &open.addon_id,
            &open.panel_id,
            epoch,
            user_id.clone(),
            Some(stamp),
            Some(&open.ctx),
        );
        if needs_restart(&open.addon_id, opened)? {
            addon_mgr
                .stop_addon_instances(&open.addon_id)
                .map_err(|e| format!("failed to restart addon '{}': {e}", open.addon_id))?;
            start()?;
        }
        return Ok(());
    }

    start()?;
    // on_start never receives the host-assigned epoch; on_panel_open is the
    // render entry that does, so a cold start still paints this panel.
    addon_mgr
        .call_panel_open(
            &open.addon_id,
            &open.panel_id,
            epoch,
            user_id,
            Some(stamp),
            Some(&open.ctx),
        )
        .map(|_| ())
        .map_err(|e| panel_open_failure(&open.addon_id, &e))
}

/// Whether a running addon must be restarted to paint the panel. Only an
/// addon without `on_panel_open` (`Ok(false)`) renders from `on_start`
/// alone. A handler that failed is not that case: restarting would take the
/// addon from every other panel and job for one connection's error, so the
/// failure goes to the page as `PanelError`.
fn needs_restart(addon_id: &str, opened: anyhow::Result<bool>) -> Result<bool, String> {
    opened
        .map(|has_handler| !has_handler)
        .map_err(|e| panel_open_failure(addon_id, &e))
}

/// Text of a failed `on_panel_open` for the page's `PanelError`. A retired
/// export shape gets its stable reason; any other error its whole chain: a
/// guest trap's top context is only "error while executing at wasm
/// backtrace", and the cause (fuel exhausted, out of memory, `unreachable`
/// after a guest panic) sits below it.
fn panel_open_failure(addon_id: &str, error: &anyhow::Error) -> String {
    match error.downcast_ref::<crate::addon::PanelOpenSignatureUnsupported>() {
        Some(unsupported) => unsupported.to_string(),
        None => format!("on_panel_open failed for addon '{addon_id}': {error:#}"),
    }
}

fn note_panel_ready(registry: &SessionRegistry, caller: &UiCaller, ready: &PanelReady) {
    let current = registry.get(caller.connection_id).is_some_and(|c| {
        c.lock()
            .panel_at_epoch(&ready.addon_id, &ready.panel_id, ready.panel_epoch)
            .is_ok()
    });
    if current {
        tracing::info!(
            addon = %ready.addon_id,
            panel = %ready.panel_id,
            first_paint_ms = ready.first_paint_ms,
            "PanelReady received"
        );
    }
}

// =============================================================================
// Action
// =============================================================================

fn ack(action: &Action, status: ActionStatus) -> UiPayload {
    UiPayload::ActionAck(ActionAck {
        addon_id: action.addon_id.clone(),
        panel_id: action.panel_id.clone(),
        panel_epoch: action.panel_epoch,
        action_id: action.action_id.clone(),
        client_action_id: action.client_action_id,
        status,
    })
}

fn rejected(code: ErrorCode, reason: &str) -> ActionStatus {
    ActionStatus::Rejected {
        reason: reason.to_owned(),
        error_code: code.as_u16(),
    }
}

fn rejection_for(error: &SessionError) -> ActionStatus {
    match error {
        SessionError::EpochMismatch { .. } => {
            rejected(ErrorCode::StalePanelEpoch, "stale panel epoch")
        }
        SessionError::ActionNotDeclared { .. } => {
            rejected(ErrorCode::UnknownAction, "action not declared by the panel")
        }
        _ => rejected(ErrorCode::UnknownPanel, "panel not open"),
    }
}

/// Whether the browser names the completion action of a live job or stream
/// binding of its user's panel. Core alone runs a completion; an addon that
/// declared the same id in a later slot must not let the page call it.
fn is_live_completion(registry: &SessionRegistry, user_id: &str, action: &Action) -> bool {
    registry.completions().is_live(
        &action.addon_id,
        user_id,
        &action.panel_id,
        &action.action_id,
    )
}

/// Refusal of a browser call of a host-only completion: to the page it is an
/// action the panel does not offer.
fn completion_refusal() -> ActionStatus {
    rejected(ErrorCode::UnknownAction, "action is a host-only completion")
}

/// Answers an action: the ack is the last message of its call and marks its
/// intent completed.
fn push_ack(
    registry: &SessionRegistry,
    connection_id: u64,
    intent: u64,
    action: &Action,
    status: ActionStatus,
) {
    push(
        registry,
        connection_id,
        OutboxItem {
            payload: ack(action, status),
            correlation_id: Some(intent),
            basis_seq: Some(intent),
        },
        Some(intent),
    );
}

fn submit_action(
    state: &Arc<AppState>,
    lanes: &Arc<UiLanes>,
    caller: &UiCaller,
    intent: u64,
    action: Action,
) -> Result<(), ProtocolError> {
    let connection = state
        .ui_sessions
        .get(caller.connection_id)
        .ok_or_else(|| ProtocolError::bad_request("no UI session on this connection"))?;
    let lane = {
        let session = connection.lock();
        session
            .panel_at_epoch(&action.addon_id, &action.panel_id, action.panel_epoch)
            .and_then(|_| {
                session.validate_action(&action.addon_id, &action.panel_id, &action.action_id)
            })
    };
    let lane = match lane {
        Ok(lane) => lane,
        Err(e) => {
            tracing::debug!(addon = %action.addon_id, action = %action.action_id, "UI action refused: {e}");
            push_ack(
                &state.ui_sessions,
                caller.connection_id,
                intent,
                &action,
                rejection_for(&e),
            );
            return Ok(());
        }
    };
    if is_live_completion(&state.ui_sessions, &caller.user_id, &action) {
        tracing::debug!(addon = %action.addon_id, action = %action.action_id, "UI action refused: host-only completion");
        push_ack(
            &state.ui_sessions,
            caller.connection_id,
            intent,
            &action,
            completion_refusal(),
        );
        return Ok(());
    }

    let ticket = LaneTicket::new();
    let stamp = UiCallStamp {
        connection_id: caller.connection_id,
        panel_id: action.panel_id.clone(),
        panel_epoch: action.panel_epoch,
        intent,
        kind: UiCallKind::Action,
        lane,
        action_id: Some(action.action_id.clone()),
        ticket: Arc::clone(&ticket),
    };
    let key = LaneKey {
        addon_id: action.addon_id.clone(),
        user_id: caller.user_id.clone(),
        panel_id: action.panel_id.clone(),
    };
    let action = Arc::new(action);
    let (run_state, reject_state) = (Arc::clone(state), Arc::clone(state));
    let (run_action_msg, reject_action) = (Arc::clone(&action), Arc::clone(&action));
    let user_id = caller.user_id.clone();
    let connection_id = caller.connection_id;
    lanes.submit(
        key,
        LaneJob {
            connection_id,
            action_id: Some(action.action_id.clone()),
            lane,
            host_only: false,
            ticket,
            run: Box::new(move || run_action(&run_state, &user_id, &run_action_msg, stamp)),
            reject: Box::new(move |why| {
                let status = match why {
                    Rejection::Superseded => {
                        rejected(ErrorCode::ActionSuperseded, "superseded by a newer call")
                    }
                    Rejection::RateLimited => ActionStatus::RateLimited {
                        retry_after_ms: RATE_LIMIT_RETRY_MS,
                    },
                    Rejection::Unavailable => ActionStatus::Error {
                        error_code: ErrorCode::InternalError.as_u16(),
                        message: "action could not run".to_owned(),
                    },
                };
                push_ack(
                    &reject_state.ui_sessions,
                    connection_id,
                    intent,
                    &reject_action,
                    status,
                );
            }),
        },
    );
    Ok(())
}

fn lane_metric(lane: ActionLane) -> &'static str {
    match lane {
        ActionLane::Serial => "ui_action_serial",
        ActionLane::Latest => "ui_action_latest",
        ActionLane::Stream => "ui_action_stream",
    }
}

/// Lane job of an Action: run the addon's handler, then ack it.
fn run_action(state: &AppState, user_id: &str, action: &Action, stamp: UiCallStamp) {
    let (connection_id, intent) = (stamp.connection_id, stamp.intent);
    let registry = &state.ui_sessions;
    if stamp.ticket.is_superseded() {
        push_ack(
            registry,
            connection_id,
            intent,
            action,
            rejected(ErrorCode::ActionSuperseded, "superseded by a newer call"),
        );
        return;
    }
    // The panel may have been reopened while the job waited in its lane.
    let still_open = registry.get(connection_id).map(|c| {
        c.lock()
            .panel_at_epoch(&action.addon_id, &action.panel_id, action.panel_epoch)
            .map(|_| ())
    });
    match still_open {
        None => return,
        Some(Err(e)) => {
            push_ack(registry, connection_id, intent, action, rejection_for(&e));
            return;
        }
        Some(Ok(())) => {}
    }
    // A job or stream started while this call waited in the lane may have
    // made its id a completion since it was admitted.
    if is_live_completion(registry, user_id, action) {
        push_ack(
            registry,
            connection_id,
            intent,
            action,
            completion_refusal(),
        );
        return;
    }
    let Some(addon_mgr) = state.addon_manager.as_ref() else {
        push_ack(
            registry,
            connection_id,
            intent,
            action,
            ActionStatus::Error {
                error_code: ErrorCode::InternalError.as_u16(),
                message: "addon manager not configured".to_owned(),
            },
        );
        return;
    };

    let tool_name = format!("ui.{}.{}", action.panel_id, action.action_id);
    let params = action_params_with_epoch(&action.params, action.panel_epoch);
    let lane = stamp.lane;
    let ticket = Arc::clone(&stamp.ticket);
    let started = Instant::now();
    let result = addon_mgr.call_ui_action(&action.addon_id, &tool_name, params, user_id, stamp);
    let took = started.elapsed();
    ui_lanes::record_handler_duration(lane_metric(lane), &action.addon_id, &action.action_id, took);

    // Params and results carry user content (note text, search queries), so
    // the click path logs only ids and timings.
    let status = if ticket.is_superseded() {
        rejected(ErrorCode::ActionSuperseded, "superseded by a newer call")
    } else {
        match result {
            Ok(_) => ActionStatus::Ok,
            Err(e) if e.downcast_ref::<CallDeadlineExceeded>().is_some() => {
                // The page shows a toast for this code; the lane moves on only
                // now that the call has returned.
                tracing::warn!(
                    tool = %tool_name,
                    elapsed_ms = took.as_millis() as u64,
                    "UI action cut off at its lane deadline"
                );
                ActionStatus::Error {
                    error_code: ErrorCode::AddonTimeout.as_u16(),
                    message: e.to_string(),
                }
            }
            Err(e) => {
                let message = e.to_string();
                // The addon's error text may quote what the user typed; the
                // page gets it in the ack, the log only its size.
                tracing::error!(
                    tool = %tool_name,
                    elapsed_ms = took.as_millis() as u64,
                    error_bytes = message.len(),
                    "UI action failed"
                );
                ActionStatus::Error {
                    error_code: ErrorCode::InternalError.as_u16(),
                    message,
                }
            }
        }
    };
    push_ack(registry, connection_id, intent, action, status);
}

// =============================================================================
// Stream completion
// =============================================================================

/// Lets the streams bound on `state`'s sessions run their `on_complete` action
/// on `lanes`. The runner holds the state weakly: the registry it is installed
/// in is part of that state.
pub(crate) fn install_stream_completion(state: &Arc<AppState>, lanes: &Arc<UiLanes>) {
    let weak = Arc::downgrade(state);
    let lanes = Arc::clone(lanes);
    state
        .ui_sessions
        .streams()
        .set_completion_runner(Arc::new(move |done| {
            if let Some(state) = weak.upgrade() {
                submit_stream_completion(&state, &lanes, done);
            }
        }));
}

/// A completion is host-only (the panel never declares it, so the browser
/// cannot call it) and `serial`: every completion runs, and it supersedes no
/// browser call of the panel.
const COMPLETION_LANE: ActionLane = ActionLane::Serial;

/// Queues the completion action on its panel's lane, behind whatever the page
/// sent before the stream ended. A panel already closed or reopened ends the
/// stream silently, like any other ending the page caused.
fn submit_stream_completion(state: &Arc<AppState>, lanes: &Arc<UiLanes>, done: StreamCompletion) {
    let Some(connection) = state.ui_sessions.get(done.connection_id) else {
        return;
    };
    let open = connection
        .lock()
        .panel_at_epoch(&done.addon_id, &done.panel_id, done.panel_epoch)
        .map(|_| ());
    match open {
        Ok(()) => {}
        Err(e) => {
            tracing::debug!(addon = %done.addon_id, action = %done.action_id, "stream completion skipped: {e}");
            return;
        }
    }
    let key = LaneKey {
        addon_id: done.addon_id.clone(),
        user_id: connection.user_id.clone(),
        panel_id: done.panel_id.clone(),
    };
    let ticket = LaneTicket::new();
    let run_ticket = Arc::clone(&ticket);
    let run_state = Arc::clone(state);
    let (addon_id, action_id) = (done.addon_id.clone(), done.action_id.clone());
    lanes.submit(
        key,
        LaneJob {
            connection_id: done.connection_id,
            action_id: Some(done.action_id.clone()),
            lane: COMPLETION_LANE,
            // Reserved room: a lane full of browser calls must not drop it.
            host_only: true,
            ticket,
            run: Box::new(move || run_stream_completion(&run_state, done, run_ticket)),
            // No browser request waits for it, so there is nobody to answer.
            reject: Box::new(move |why| {
                tracing::debug!(addon = %addon_id, action = %action_id, ?why, "stream completion not run");
            }),
        },
    );
}

/// Stamp and user of a completion about to run, or `None` when its panel was
/// closed or reopened while it waited.
///
/// Its intent (sent as `basis_seq`, without `correlation_id`) is the later of
/// the binding action's intent and the last intent the connection completed
/// before this run: never below the stream's own patches, so the browser's
/// freshness gate admits what the completion writes over the streamed text,
/// and never below an action the lane already ran, whose writes the handler
/// now reads. An action sent after the completion started stays newer.
fn completion_stamp(
    registry: &SessionRegistry,
    done: &StreamCompletion,
    ticket: Arc<LaneTicket>,
) -> Option<(UiCallStamp, String)> {
    let connection = registry.get(done.connection_id)?;
    let session = connection.lock();
    session
        .panel_at_epoch(&done.addon_id, &done.panel_id, done.panel_epoch)
        .ok()?;
    let stamp = UiCallStamp {
        connection_id: done.connection_id,
        panel_id: done.panel_id.clone(),
        panel_epoch: done.panel_epoch,
        intent: done.binding_intent.max(session.last_completed_intent()),
        kind: UiCallKind::StreamCompletion,
        lane: COMPLETION_LANE,
        action_id: Some(done.action_id.clone()),
        ticket,
    };
    Some((stamp, connection.user_id.clone()))
}

/// Params of a completion action: the final text, why the stream ended, the
/// host-validated panel epoch, the host-only completion marker and - only
/// when a search flow answered - the fragments the text cites (`citations`).
fn completion_params(done: &StreamCompletion) -> Result<CborMap, JsonError> {
    let mut entries = vec![
        (
            "finish_reason".to_owned(),
            SpecValue::Text(done.finish_reason.as_str().to_owned()),
        ),
        ("text".to_owned(), SpecValue::Text(done.text.clone())),
        ("__panel_epoch".to_owned(), SpecValue::U64(done.panel_epoch)),
        (HOST_COMPLETION_PARAM.to_owned(), SpecValue::Bool(true)),
    ];
    if let Some(citations) = &done.citations {
        entries.push(("citations".to_owned(), json_to_value(citations)?));
    }
    Ok(CborMap(entries))
}

/// Lane job of a stream completion: runs the host-only action without an ack.
fn run_stream_completion(state: &AppState, done: StreamCompletion, ticket: Arc<LaneTicket>) {
    if ticket.is_superseded() {
        return;
    }
    let Some((stamp, user_id)) = completion_stamp(&state.ui_sessions, &done, ticket) else {
        tracing::debug!(addon = %done.addon_id, action = %done.action_id, "stream completion skipped: panel gone");
        return;
    };
    let Some(addon_mgr) = state.addon_manager.as_ref() else {
        tracing::warn!(addon = %done.addon_id, "stream completion skipped: addon manager not configured");
        return;
    };
    let tool_name = format!("ui.{}.{}", done.panel_id, done.action_id);
    let params = match completion_params(&done) {
        Ok(params) => params,
        Err(e) => {
            tracing::error!(tool = %tool_name, "stream completion skipped: citations without a CBOR form: {e}");
            return;
        }
    };
    let started = Instant::now();
    let result = addon_mgr.call_ui_action(&done.addon_id, &tool_name, params, &user_id, stamp);
    let took = started.elapsed();
    ui_lanes::record_handler_duration(
        lane_metric(COMPLETION_LANE),
        &done.addon_id,
        &done.action_id,
        took,
    );
    // The text is the user's answer: logs carry its length only.
    match result {
        Ok(_) => tracing::debug!(
            tool = %tool_name,
            text_bytes = done.text.len(),
            finish_reason = done.finish_reason.as_str(),
            elapsed_ms = took.as_millis() as u64,
            "stream completion ran"
        ),
        Err(e) => tracing::error!(
            tool = %tool_name,
            text_bytes = done.text.len(),
            elapsed_ms = took.as_millis() as u64,
            error_bytes = e.to_string().len(),
            "stream completion failed"
        ),
    }
}

/// Builds the addon tool params for a UI action, injecting the HOST-validated
/// `panel_epoch` under the reserved key `__panel_epoch`. WASM instances are pooled /
/// reused, so the addon's static panel-epoch can be stale/foreign - the addon MUST adopt
/// the action's epoch as the source of truth (per-panel field keying + emitting
/// StatePatch/SlotContent with the correct epoch, else the host rejects them as stale).
///
/// Every host-reserved key the browser sent is dropped first: only Core sets
/// `__panel_epoch`, `__job_id` or `__host_completion`, so a handler can trust
/// them. The browser's `__ui` view-state values (`include_state`) stay.
fn action_params_with_epoch(params: &CborMap, panel_epoch: u64) -> CborMap {
    let mut entries: Vec<(String, SpecValue)> = params
        .0
        .iter()
        .filter(|(key, _)| !is_host_reserved_param(key))
        .cloned()
        .collect();
    entries.push(("__panel_epoch".to_owned(), SpecValue::U64(panel_epoch)));
    CborMap(entries)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::ui_session::UiOutbox;
    use minicbor::Encode;
    use std::collections::{HashMap, HashSet};
    use std::time::Duration;
    use tentaflow_protocol::ProtocolErrorCode;
    use tentaflow_sdk_spec::protocol::ui::panel::PanelClose;
    use tentaflow_sdk_spec::Envelope;

    const CONN: u64 = 42;

    fn setup() -> (Arc<AppState>, Arc<UiLanes>, UiCaller, Arc<UiOutbox>) {
        let state = AppState::for_test();
        install(&state, "contacts", true, false);
        let outbox = state.ui_sessions.register(CONN, "user-1", false);
        let caller = UiCaller {
            connection_id: CONN,
            user_id: "user-1".into(),
            org_id: None,
            is_admin: false,
        };
        (state, Arc::new(UiLanes::default()), caller, outbox)
    }

    fn install(state: &AppState, addon_id: &str, enabled: bool, admin_only: bool) {
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, name, version, package_id, package_version, \
                 is_enabled, admin_only) VALUES (?1, ?1, '1.0.0', ?1, '1.0.0', ?2, ?3)",
                rusqlite::params![addon_id, enabled, admin_only],
            )
            .unwrap();
    }

    fn panel_error(env: &Envelope<UiPayload>) -> &PanelError {
        match &env.payload {
            UiPayload::PanelError(e) => e,
            other => panic!("expected PanelError, got {other:?}"),
        }
    }

    fn encode(payload: &UiPayload) -> Vec<u8> {
        let mut buf = Vec::new();
        payload
            .encode(&mut minicbor::Encoder::new(&mut buf), &mut ())
            .unwrap();
        buf
    }

    fn panel_open(addon_id: &str, panel_id: &str) -> Vec<u8> {
        panel_open_in(addon_id, panel_id, "en")
    }

    fn panel_open_in(addon_id: &str, panel_id: &str, locale: &str) -> Vec<u8> {
        use tentaflow_sdk_spec::protocol::ui::panel::{PanelOpenContext, Viewport};
        encode(&UiPayload::PanelOpen(PanelOpen {
            addon_id: addon_id.to_owned(),
            panel_id: panel_id.to_owned(),
            ctx: PanelOpenContext {
                user_id: "user-1".to_owned(),
                locale: locale.to_owned(),
                theme: "dark".to_owned(),
                viewport: Viewport {
                    width_px: 1920,
                    height_px: 1080,
                    density: 1.0,
                },
                deep_link: None,
                prefers_reduced_motion: false,
                prefers_high_contrast: false,
                assigned_epoch: 0,
                collection_cursors: Vec::new(),
                ui_state: Vec::new(),
            },
        }))
    }

    fn panel_close(epoch: u64) -> Vec<u8> {
        use tentaflow_sdk_spec::protocol::ui::panel::CloseReason;
        encode(&UiPayload::PanelClose(PanelClose {
            addon_id: "contacts".into(),
            panel_id: "main".into(),
            panel_epoch: epoch,
            reason: CloseReason::UserNavigated,
        }))
    }

    fn action(epoch: u64, action_id: &str) -> Vec<u8> {
        use tentaflow_sdk_spec::protocol::control::CborMap;
        use tentaflow_sdk_spec::protocol::ids::ClientActionId;
        encode(&UiPayload::Action(Action {
            addon_id: "contacts".into(),
            panel_id: "main".into(),
            panel_epoch: epoch,
            action_id: action_id.to_owned(),
            params: CborMap(vec![]),
            form_values: None,
            user_gesture: true,
            client_action_id: ClientActionId::from_bytes([1; 16]),
        }))
    }

    /// Opens contacts/main directly (no addon to render it) with a shell
    /// declaring `actions`.
    fn open_with_actions(state: &AppState, actions: &[(&str, ActionLane)]) -> u64 {
        let epoch = state
            .ui_sessions
            .open_panel(CONN, "contacts", "main")
            .unwrap();
        let declared: HashMap<String, ActionLane> =
            actions.iter().map(|(a, l)| (a.to_string(), *l)).collect();
        state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .register_shell(
                "contacts",
                "main",
                epoch,
                HashSet::new(),
                declared,
                Vec::new(),
                Vec::new(),
            )
            .unwrap();
        epoch
    }

    fn drain(outbox: &UiOutbox) -> Vec<Envelope<UiPayload>> {
        std::iter::from_fn(|| outbox.pop_encoded())
            .map(|b| minicbor::decode(&b).unwrap())
            .collect()
    }

    async fn next(outbox: &UiOutbox) -> Envelope<UiPayload> {
        let bytes = tokio::time::timeout(Duration::from_secs(5), outbox.next_encoded())
            .await
            .expect("outbox stayed empty")
            .expect("outbox closed");
        minicbor::decode(&bytes).unwrap()
    }

    fn ack_status(env: &Envelope<UiPayload>) -> &ActionStatus {
        match &env.payload {
            UiPayload::ActionAck(a) => &a.status,
            other => panic!("expected ActionAck, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn undeclared_action_is_acked_rejected_at_once() {
        let (state, lanes, caller, outbox) = setup();
        let epoch = open_with_actions(&state, &[("save", ActionLane::Serial)]);
        handle_ui_frame(&state, &lanes, &caller, 77, &action(epoch, "delete")).unwrap();
        let env = drain(&outbox).pop().unwrap();
        assert_eq!((env.correlation_id, env.basis_seq), (Some(77), Some(77)));
        assert!(matches!(
            ack_status(&env),
            ActionStatus::Rejected { error_code, .. } if *error_code == ErrorCode::UnknownAction.as_u16()
        ));
        assert_eq!(
            state
                .ui_sessions
                .get(CONN)
                .unwrap()
                .lock()
                .basis_at(crate::addon::ui_session::CompletionMark::now()),
            crate::addon::ui_session::BackgroundBasis::Known(Some(77))
        );
    }

    #[tokio::test]
    async fn stale_epoch_and_closed_panel_are_acked_rejected() {
        let (state, lanes, caller, outbox) = setup();
        let epoch = open_with_actions(&state, &[("save", ActionLane::Serial)]);
        handle_ui_frame(&state, &lanes, &caller, 5, &action(epoch + 1_000, "save")).unwrap();
        assert!(matches!(
            ack_status(&drain(&outbox)[0]),
            ActionStatus::Rejected { error_code, .. } if *error_code == ErrorCode::StalePanelEpoch.as_u16()
        ));
        handle_ui_frame(&state, &lanes, &caller, 6, &panel_close(epoch)).unwrap();
        handle_ui_frame(&state, &lanes, &caller, 7, &action(epoch, "save")).unwrap();
        assert!(matches!(
            ack_status(&drain(&outbox)[0]),
            ActionStatus::Rejected { error_code, .. } if *error_code == ErrorCode::UnknownPanel.as_u16()
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn declared_action_runs_on_its_lane_and_is_acked_after() {
        // No addon manager in the test state: the job runs and acks the error.
        let (state, lanes, caller, outbox) = setup();
        let epoch = open_with_actions(&state, &[("save", ActionLane::Serial)]);
        handle_ui_frame(&state, &lanes, &caller, 9, &action(epoch, "save")).unwrap();
        let env = next(&outbox).await;
        assert_eq!(env.correlation_id, Some(9));
        assert!(matches!(
            ack_status(&env),
            ActionStatus::Error { message, .. } if message.contains("addon manager")
        ));
    }

    #[tokio::test]
    async fn panel_close_with_an_unknown_epoch_is_silent() {
        let (state, lanes, caller, outbox) = setup();
        let epoch = open_with_actions(&state, &[]);
        handle_ui_frame(&state, &lanes, &caller, 3, &panel_close(epoch + 1_000)).unwrap();
        assert!(state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .get_panel("contacts", "main")
            .is_some());
        assert!(drain(&outbox).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn panel_open_that_renders_nothing_reports_a_panel_error() {
        let (state, lanes, caller, outbox) = setup();
        handle_ui_frame(&state, &lanes, &caller, 11, &panel_open("contacts", "main")).unwrap();
        let env = next(&outbox).await;
        assert_eq!(env.correlation_id, Some(11));
        assert!(matches!(env.payload, UiPayload::PanelError(ref e) if e.panel_id == "main"));
        assert!(state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .get_panel("contacts", "main")
            .is_none());
    }

    // Current-thread runtime: the lane worker cannot run (and forget the
    // panel the test addon never renders) before the assertion.
    #[tokio::test]
    async fn panel_open_records_the_page_locale_for_the_shell() {
        let (state, lanes, caller, _outbox) = setup();
        handle_ui_frame(
            &state,
            &lanes,
            &caller,
            10,
            &panel_open_in("contacts", "main", "pl"),
        )
        .unwrap();
        let connection = state.ui_sessions.get(CONN).unwrap();
        let state_guard = connection.lock();
        let panel = state_guard
            .get_panel("contacts", "main")
            .expect("panel opened");
        assert_eq!(panel.locale.as_deref(), Some("pl"));
    }

    #[tokio::test]
    async fn panel_open_of_a_hidden_addon_is_refused() {
        let (state, lanes, caller, outbox) = setup();
        install(&state, "secret", true, true);
        handle_ui_frame(&state, &lanes, &caller, 12, &panel_open("secret", "main")).unwrap();
        let env = drain(&outbox).pop().unwrap();
        assert_eq!(env.correlation_id, Some(12));
        assert_eq!(panel_error(&env).code, ErrorCode::UnknownPanel);
        assert!(state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .get_panel("secret", "main")
            .is_none());
        // An addon that is not installed at all reads the same.
        handle_ui_frame(&state, &lanes, &caller, 13, &panel_open("nowhere", "main")).unwrap();
        let env = drain(&outbox).pop().unwrap();
        assert_eq!(panel_error(&env).code, ErrorCode::UnknownPanel);
        assert_eq!(panel_error(&env).message, "panel not available");
    }

    #[tokio::test]
    async fn panel_open_of_a_disabled_addon_is_refused_even_for_an_admin() {
        let (state, lanes, mut caller, outbox) = setup();
        install(&state, "off", false, false);
        for is_admin in [false, true] {
            caller.is_admin = is_admin;
            handle_ui_frame(&state, &lanes, &caller, 14, &panel_open("off", "main")).unwrap();
            let env = drain(&outbox).pop().unwrap();
            assert_eq!(panel_error(&env).code, ErrorCode::UnknownPanel);
            assert!(state
                .ui_sessions
                .get(CONN)
                .unwrap()
                .lock()
                .get_panel("off", "main")
                .is_none());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_admin_opens_an_addon_hidden_from_users() {
        let (state, lanes, mut caller, outbox) = setup();
        install(&state, "secret", true, true);
        caller.is_admin = true;
        handle_ui_frame(&state, &lanes, &caller, 15, &panel_open("secret", "main")).unwrap();
        // Admitted: the open reaches the lane and fails only for want of an
        // addon manager in the test state.
        let env = next(&outbox).await;
        assert_eq!(env.correlation_id, Some(15));
        assert_eq!(panel_error(&env).code, ErrorCode::InternalError);
        assert!(panel_error(&env).message.contains("addon manager"));
    }

    #[tokio::test]
    async fn panel_open_past_the_connection_cap_is_refused() {
        use crate::addon::ui_session::MAX_OPEN_PANELS_PER_CONNECTION;
        let (state, lanes, caller, outbox) = setup();
        for i in 0..MAX_OPEN_PANELS_PER_CONNECTION {
            state
                .ui_sessions
                .open_panel(CONN, "contacts", &format!("p{i}"))
                .unwrap();
        }
        handle_ui_frame(
            &state,
            &lanes,
            &caller,
            16,
            &panel_open("contacts", "invented"),
        )
        .unwrap();
        let env = drain(&outbox).pop().unwrap();
        assert_eq!(env.correlation_id, Some(16));
        assert_eq!(panel_error(&env).code, ErrorCode::RateLimited);
        assert!(state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .get_panel("contacts", "invented")
            .is_none());
    }

    #[tokio::test]
    async fn addon_only_tag_is_a_protocol_error() {
        use tentaflow_sdk_spec::protocol::ui::state::StateSnapshot;
        let (state, lanes, caller, _) = setup();
        let frame = encode(&UiPayload::StateSnapshot(StateSnapshot {
            addon_id: "x".to_owned(),
            panel_id: "y".to_owned(),
            panel_epoch: 1,
            state_revision: 0,
            entries: vec![],
            truncated: false,
        }));
        let err = handle_ui_frame(&state, &lanes, &caller, 1, &frame).unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
        assert!(err.message.contains("frontend only"));
    }

    /// A page built before the integer-keyed wire still sends a path segment
    /// as `{"kind":"key","value":...}`: the frame is refused before any lane
    /// or panel sees it.
    #[tokio::test]
    async fn panel_open_with_an_old_form_path_segment_is_a_bad_request() {
        use tentaflow_sdk_spec::protocol::ui::panel::{PanelOpenContext, Viewport};
        use tentaflow_sdk_spec::protocol::ui::slot::StateEntry;
        use tentaflow_sdk_spec::protocol::value::Value;
        use tentaflow_sdk_spec::{PathSegment, StatePath};
        let (state, lanes, caller, outbox) = setup();
        let frame = encode(&UiPayload::PanelOpen(PanelOpen {
            addon_id: "contacts".into(),
            panel_id: "main".into(),
            ctx: PanelOpenContext {
                user_id: String::new(),
                locale: "en".into(),
                theme: "dark".into(),
                viewport: Viewport {
                    width_px: 1,
                    height_px: 1,
                    density: 1.0,
                },
                deep_link: None,
                prefers_reduced_motion: false,
                prefers_high_contrast: false,
                assigned_epoch: 0,
                collection_cursors: Vec::new(),
                ui_state: vec![StateEntry {
                    path: StatePath::new(vec![PathSegment::Key("__ui".into())]),
                    value: Value::Text("list".into()),
                }],
            },
        }));
        // Bare tstr "__ui" -> {"kind": "key", "value": "__ui"} (canonical).
        let bare = [0x64, b'_', b'_', b'u', b'i'];
        let at = frame
            .windows(bare.len())
            .position(|w| w == bare)
            .expect("the segment is on the wire");
        let mut old = frame[..at].to_vec();
        old.extend_from_slice(&[0xa2, 0x64, b'k', b'i', b'n', b'd', 0x63, b'k', b'e', b'y']);
        old.extend_from_slice(&[0x65, b'v', b'a', b'l', b'u', b'e']);
        old.extend_from_slice(&frame[at..]);

        let err = handle_ui_frame(&state, &lanes, &caller, 1, &old).unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
        assert!(drain(&outbox).is_empty());
        assert!(state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .get_panel("contacts", "main")
            .is_none());
    }

    #[tokio::test]
    async fn frame_without_a_ui_session_is_a_protocol_error() {
        let (state, lanes, mut caller, _) = setup();
        caller.connection_id = 4242;
        assert!(
            handle_ui_frame(&state, &lanes, &caller, 1, &panel_open("contacts", "main")).is_err()
        );
        assert!(handle_ui_frame(&state, &lanes, &caller, 2, &action(1, "save")).is_err());
    }

    #[tokio::test]
    async fn call_messages_come_before_the_ack_with_continuous_ids() {
        use crate::addon::host_functions::ui::route_ui_payload;
        use tentaflow_sdk_spec::protocol::ids::ClientActionId;
        use tentaflow_sdk_spec::protocol::ui::bind::{PathSegment, StatePath};
        use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
        use tentaflow_sdk_spec::protocol::ui::state::StatePatch;
        use tentaflow_sdk_spec::protocol::value::Value;

        let (state, _, _, outbox) = setup();
        let epoch = open_with_actions(&state, &[("save", ActionLane::Serial)]);
        let stamp = UiCallStamp {
            connection_id: CONN,
            panel_id: "main".into(),
            panel_epoch: epoch,
            intent: 31,
            kind: UiCallKind::Action,
            lane: ActionLane::Serial,
            action_id: Some("save".into()),
            ticket: LaneTicket::new(),
        };
        // What the handler renders while it runs ...
        for _ in 0..2 {
            let patch = UiPayload::StatePatch(StatePatch {
                addon_id: "contacts".into(),
                panel_id: "main".into(),
                panel_epoch: epoch,
                base_revision: 0,
                new_revision: 0,
                ops: vec![PatchOp {
                    path: StatePath::new(vec![PathSegment::Key("n".into())]),
                    op: PatchOpKind::Set {
                        value: Value::U64(1),
                    },
                }],
            });
            route_ui_payload(
                &state.ui_sessions,
                "contacts",
                Some("user-1"),
                Some(&stamp),
                crate::addon::ui_session::CompletionMark::now(),
                patch,
                &crate::addon::host_functions::ui::RoutePolicy::default(),
            )
            .unwrap();
        }
        // ... and the ack the lane job queues when it returns.
        let msg = Action {
            addon_id: "contacts".into(),
            panel_id: "main".into(),
            panel_epoch: epoch,
            action_id: "save".into(),
            params: Default::default(),
            form_values: None,
            user_gesture: true,
            client_action_id: ClientActionId::from_bytes([2; 16]),
        };
        push_ack(&state.ui_sessions, CONN, 31, &msg, ActionStatus::Ok);

        let got = drain(&outbox);
        assert_eq!(
            got.iter().map(|e| e.msg_id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(got
            .iter()
            .all(|e| e.correlation_id == Some(31) && e.basis_seq == Some(31)));
        assert!(matches!(got[2].payload, UiPayload::ActionAck(_)));
    }

    fn completion(epoch: u64, action_id: &str) -> StreamCompletion {
        StreamCompletion {
            addon_id: "contacts".into(),
            connection_id: CONN,
            panel_id: "main".into(),
            panel_epoch: epoch,
            binding_intent: 40,
            action_id: action_id.into(),
            text: "odpowiedź [1]".into(),
            finish_reason: crate::addon::ui_stream::FinishReason::Cap,
            citations: None,
            claim: None,
        }
    }

    /// A search flow's citations reach the completion action beside its text;
    /// a stream no search flow answered has no `citations` key at all.
    #[test]
    fn completion_params_carry_citations_only_when_a_search_flow_answered() {
        use tentaflow_sdk_spec::protocol::value::Value as SV;

        let plain = completion_params(&completion(9, "done-1")).expect("params");
        assert_eq!(
            plain,
            CborMap(vec![
                ("finish_reason".into(), SV::Text("cap".into())),
                ("text".into(), SV::Text("odpowiedź [1]".into())),
                ("__panel_epoch".into(), SV::U64(9)),
                ("__host_completion".into(), SV::Bool(true)),
            ])
        );

        let cited = serde_json::json!([{"doc_id": "d1", "n": 1}]);
        let done = StreamCompletion {
            citations: Some(cited.clone()),
            ..completion(9, "done-1")
        };
        let params = completion_params(&done).expect("params");
        let citations = params
            .0
            .iter()
            .find(|(key, _)| key == "citations")
            .map(|(_, value)| tentaflow_sdk_spec::protocol::value_json::value_to_json(value))
            .expect("citations key")
            .expect("citations convert");
        assert_eq!(citations, cited);
    }

    #[tokio::test]
    async fn stream_completion_is_stamped_no_older_than_the_binding_or_the_lane() {
        let (state, _lanes, _caller, _outbox) = setup();
        // The completion action is host-only: the panel declares only `ping`.
        let epoch = open_with_actions(&state, &[("ping", ActionLane::Latest)]);
        let stamp_of =
            |done: &StreamCompletion| completion_stamp(&state.ui_sessions, done, LaneTicket::new());
        let done = completion(epoch, "search_done");

        let (stamp, user) = stamp_of(&done).expect("panel open");
        assert_eq!(user, "user-1");
        assert_eq!(
            (stamp.intent, stamp.kind, stamp.lane, stamp.panel_epoch),
            (40, UiCallKind::StreamCompletion, ActionLane::Serial, epoch),
            "nothing completed after the binding: its intent is the basis"
        );
        // An action the lane ran after the binding completed: the completion
        // reads what it wrote, so it is based on it.
        state
            .ui_sessions
            .get(CONN)
            .unwrap()
            .lock()
            .complete_intent(45);
        assert_eq!(stamp_of(&done).unwrap().0.intent, 45);

        assert!(stamp_of(&completion(epoch + 1_000, "search_done")).is_none());
        state
            .ui_sessions
            .close_panel(CONN, "contacts", "main", epoch);
        assert!(
            stamp_of(&done).is_none(),
            "a closed panel runs no completion"
        );
    }

    #[tokio::test]
    async fn a_browser_call_of_a_completion_action_is_refused() {
        let (state, lanes, caller, outbox) = setup();
        let epoch = open_with_actions(&state, &[("search", ActionLane::Stream)]);
        // Core runs the host-only completion on this panel...
        assert!(completion_stamp(
            &state.ui_sessions,
            &completion(epoch, "search_done"),
            LaneTicket::new()
        )
        .is_some());
        // ...but the page cannot call it: it is no declared action.
        handle_ui_frame(&state, &lanes, &caller, 81, &action(epoch, "search_done")).unwrap();
        let env = drain(&outbox).pop().unwrap();
        assert_eq!(env.correlation_id, Some(81));
        assert!(matches!(
            ack_status(&env),
            ActionStatus::Rejected { error_code, .. } if *error_code == ErrorCode::UnknownAction.as_u16()
        ));
    }

    /// A `serial` action whose guest runs 3 s is acked `AddonTimeout` at its
    /// 2 s lane deadline, and the action queued behind it then runs on a
    /// fresh worker (desktop: wasmtime epoch interruption).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_action_past_its_lane_deadline_is_acked_addon_timeout_and_the_lane_moves_on() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let mut state = AppState::for_test();
            crate::addon::deadline_fixture::install(&state.db, "contacts");
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = Arc::new(
                crate::addon::AddonManager::new(state.db.clone(), cipher).expect("addon manager"),
            );
            Arc::get_mut(&mut state)
                .expect("test state is not shared yet")
                .addon_manager = Some(Arc::clone(&manager));
            let outbox = state.ui_sessions.register(CONN, "user-1", false);
            let caller = UiCaller {
                connection_id: CONN,
                user_id: "user-1".into(),
                org_id: None,
                is_admin: false,
            };
            let lanes = Arc::new(UiLanes::default());
            let epoch = open_with_actions(
                &state,
                &[("spinZ", ActionLane::Serial), ("quick", ActionLane::Serial)],
            );

            rt.block_on(async {
                let started = Instant::now();
                handle_ui_frame(&state, &lanes, &caller, 1, &action(epoch, "spinZ")).unwrap();
                handle_ui_frame(&state, &lanes, &caller, 2, &action(epoch, "quick")).unwrap();

                let first = next(&outbox).await;
                let took = started.elapsed();
                assert_eq!(first.correlation_id, Some(1));
                assert!(
                    matches!(
                        ack_status(&first),
                        ActionStatus::Error { error_code, .. }
                            if *error_code == ErrorCode::AddonTimeout.as_u16()
                    ),
                    "{:?}",
                    ack_status(&first)
                );
                assert!(
                    took >= Duration::from_millis(1950) && took < Duration::from_millis(2700),
                    "acked after {took:?}"
                );

                let second = next(&outbox).await;
                assert_eq!(second.correlation_id, Some(2));
                assert_eq!(ack_status(&second), &ActionStatus::Ok);
            });
            assert_eq!(
                crate::addon::deadline_fixture::pooled(&manager, "contacts").len(),
                1,
                "the trapped worker was replaced, not leaked"
            );
        });
    }

    /// A running addon without `on_panel_open` is restarted by addon id: its
    /// old worker is stopped and one fresh worker serves it, instead of the
    /// old one staying beside a new one.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_panel_open_without_the_export_restarts_the_running_addon() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let mut state = AppState::for_test();
            crate::addon::deadline_fixture::install(&state.db, "contacts");
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = Arc::new(
                crate::addon::AddonManager::new(state.db.clone(), cipher).expect("addon manager"),
            );
            Arc::get_mut(&mut state)
                .expect("test state is not shared yet")
                .addon_manager = Some(Arc::clone(&manager));
            let old = manager
                .start_addon("contacts", None, None)
                .expect("running addon");
            let caller = UiCaller {
                connection_id: CONN,
                user_id: "user-1".into(),
                org_id: None,
                is_admin: false,
            };
            let open = match minicbor::decode::<UiPayload>(&panel_open("contacts", "main")) {
                Ok(UiPayload::PanelOpen(open)) => open,
                other => panic!("expected PanelOpen, got {other:?}"),
            };
            let stamp = UiCallStamp {
                connection_id: CONN,
                panel_id: "main".into(),
                panel_epoch: 1,
                intent: 1,
                kind: UiCallKind::PanelOpen,
                lane: ActionLane::Serial,
                action_id: None,
                ticket: LaneTicket::new(),
            };

            open_in_addon(&state, &caller, &open, stamp).expect("panel open");

            let pooled = crate::addon::deadline_fixture::pooled(&manager, "contacts");
            assert_eq!(pooled.len(), 1, "one worker after the restart: {pooled:?}");
            assert_ne!(pooled[0], old, "the old worker was stopped");
            assert!(manager.has_running_instance("contacts"));
        });
    }

    /// A failed `on_panel_open` becomes the page's `PanelError` and never a
    /// restart; only an addon without the export is restarted.
    #[test]
    fn only_a_missing_panel_open_restarts_the_addon() {
        assert_eq!(needs_restart("notes", Ok(true)), Ok(false));
        assert_eq!(needs_restart("notes", Ok(false)), Ok(true));
        let trap = needs_restart("notes", Err(anyhow::anyhow!("wasm trap: unreachable")));
        assert_eq!(
            trap,
            Err("on_panel_open failed for addon 'notes': wasm trap: unreachable".into())
        );
        let unsupported = crate::addon::PanelOpenSignatureUnsupported {
            addon_id: "notes".into(),
        };
        let shape = needs_restart("notes", Err(unsupported.clone().into())).unwrap_err();
        assert_eq!(shape, unsupported.to_string());
        assert!(
            shape.starts_with("panel_open_signature_unsupported:"),
            "{shape}"
        );
    }

    /// The browser cannot forge what only Core sets: every host-reserved key
    /// it sends is dropped before Core adds its own, while the `__ui` values
    /// of `include_state` reach the handler.
    #[test]
    fn browser_params_lose_every_host_reserved_key() {
        use tentaflow_sdk_spec::protocol::value::Value as SV;

        let forged = CborMap(vec![
            ("text".into(), SV::Text("forged answer".into())),
            ("__host_completion".into(), SV::Bool(true)),
            ("__panel_epoch".into(), SV::U64(1)),
            ("__job_id".into(), SV::Text("job-x".into())),
            ("__anything".into(), SV::Null),
            ("__uix".into(), SV::Null),
            ("__ui".into(), SV::Text("whole view state".into())),
            ("__ui.tree_selected".into(), SV::Text("panels".into())),
        ]);
        let out = action_params_with_epoch(&forged, 7);
        assert_eq!(
            out,
            CborMap(vec![
                ("text".into(), SV::Text("forged answer".into())),
                ("__ui".into(), SV::Text("whole view state".into())),
                ("__ui.tree_selected".into(), SV::Text("panels".into())),
                ("__panel_epoch".into(), SV::U64(7)),
            ])
        );
    }

    /// An addon that declares its completion id in a later slot does not open
    /// it to the page: while a job or stream will run it, a browser call of
    /// that id is refused before it reaches a lane.
    #[tokio::test]
    async fn a_declared_action_that_is_a_live_completion_is_refused() {
        let (state, lanes, caller, outbox) = setup();
        let epoch = open_with_actions(&state, &[("search_done", ActionLane::Serial)]);
        let claim =
            state
                .ui_sessions
                .completions()
                .claim("contacts", "user-1", "main", "search_done");

        handle_ui_frame(&state, &lanes, &caller, 82, &action(epoch, "search_done")).unwrap();
        let env = drain(&outbox).pop().unwrap();
        assert_eq!(env.correlation_id, Some(82));
        assert!(matches!(
            ack_status(&env),
            ActionStatus::Rejected { error_code, reason }
                if *error_code == ErrorCode::UnknownAction.as_u16()
                    && reason == "action is a host-only completion"
        ));

        // Another user's completion of the same id does not block this one.
        drop(claim);
        let _other =
            state
                .ui_sessions
                .completions()
                .claim("contacts", "user-2", "main", "search_done");
        handle_ui_frame(&state, &lanes, &caller, 83, &action(epoch, "search_done")).unwrap();
        let env = next(&outbox).await;
        assert_eq!(env.correlation_id, Some(83));
        assert!(
            !matches!(ack_status(&env), ActionStatus::Rejected { .. }),
            "{:?}",
            ack_status(&env)
        );
    }
}
