//! Measuring a server, asked for from the console: every request names its
//! server, runs there and is answered from there.

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    AdminPassword, MessageBody, ProfilingActiveInfoResponse, ProfilingCollectorsStatusResponse,
    ProfilingDeleteResponse, ProfilingDownloadResponse, ProfilingInstallResponse,
    ProfilingPayload as P, ProfilingReportResponse, ProfilingSessionEntry,
    ProfilingSessionsResponse, ProfilingStopResponse, ProfilingValidateSudoResponse, ProtocolError,
    ProtocolErrorCode, ServicePauseRequest, ServicePayload, ServiceStartRequest,
};

use super::handlers::{audit, require_user_id, service_pause, service_start, user_id_to_uuid};
use super::HandlerContext;
use crate::elevation::{ElevationRunner, ElevationToken};
use crate::profiling::session::{self, SessionError};
use crate::profiling::storage::{SessionEntry, SessionKind, StorageError};
use crate::profiling::tools::{self, Machine};
use crate::profiling::PROFILE_STORAGE;

impl From<StorageError> for ProtocolError {
    fn from(e: StorageError) -> Self {
        use StorageError as E;
        let code = match &e {
            E::InvalidSessionId(_) | E::InvalidNodeId(_) | E::InvalidCollectorId(_) => {
                ProtocolErrorCode::BadRequest
            }
            E::NotFound(_) => ProtocolErrorCode::NotFound,
            _ => ProtocolErrorCode::Internal,
        };
        Self::new(code, e.to_string())
    }
}

impl From<SessionError> for ProtocolError {
    fn from(e: SessionError) -> Self {
        use SessionError as E;
        let code = match e {
            E::Storage(e) => return e.into(),
            E::Busy => ProtocolErrorCode::Conflict,
            E::NotRunning => ProtocolErrorCode::NotFound,
            E::Scope(_) | E::Password(_) => ProtocolErrorCode::BadRequest,
            E::Nothing(_) => ProtocolErrorCode::NotAvailable,
        };
        Self::new(code, e.to_string())
    }
}

/// The server a request is for.
fn server(payload: &P) -> Option<&str> {
    Some(match payload {
        P::StartRequest(r) => &r.node_id,
        P::StopRequest(r) => &r.node_id,
        P::SessionsRequest(r) => &r.node_id,
        P::ReportRequest(r) => &r.node_id,
        P::DeleteRequest(r) => &r.node_id,
        P::DownloadRequest(r) => &r.node_id,
        P::ActiveInfoRequest(r) => &r.node_id,
        P::ValidateSudoRequest(r) => &r.node_id,
        P::CollectorsStatusRequest(r) => &r.node_id,
        P::InstallRequest(r) => &r.node_id,
        _ => return None,
    })
}

fn token(password: AdminPassword) -> Option<ElevationToken> {
    (!password.0.is_empty()).then(|| ElevationToken::new_sudo(password.0))
}

fn blocking(e: tokio::task::JoinError) -> ProtocolError {
    ProtocolError::internal(e.to_string())
}

#[handler(variant = "ProfilingBody", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn profiling_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::ProfilingBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected ProfilingBody"));
    };
    let server = server(payload)
        .ok_or_else(|| ProtocolError::bad_request("expected a profiling request"))?;
    if !server.is_empty() && server != ctx.state.local_node_id.as_ref() {
        let body = tentaflow_protocol::cbor::encode(req)
            .map_err(|e| ProtocolError::internal(format!("request encode: {e}")))?;
        return super::app_route::forward_to_node(ctx, server, body).await;
    }
    here(payload.clone(), ctx).await.map(MessageBody::ProfilingBody)
}

async fn here(payload: P, ctx: &HandlerContext) -> Result<P, ProtocolError> {
    let node_id = ctx.state.local_node_id.to_string();
    let log = |what: &str, session: Option<&str>, details: Option<String>| {
        let person = require_user_id(ctx).ok().map(|id| user_id_to_uuid(&id));
        let session = session.map(|id| format!("session:{id}"));
        audit(ctx, person.as_deref(), what, session.as_deref(), details.as_deref());
    };
    Ok(match payload {
        P::StartRequest(r) => {
            let details = serde_json::json!({
                "scope": r.scope,
                "label": r.label,
                "administrator": !r.elevation_password.0.is_empty(),
                "restart_service": r.restart_service,
            });
            let password = token(r.elevation_password);
            let started = session::start(node_id, r.scope, r.label, password).await?;
            log("profiling.start", Some(&started.session_id), Some(details.to_string()));
            if let Some(service_id) = r.restart_service {
                tokio::spawn(restart(ctx.clone(), service_id));
            }
            P::StartResponse(started)
        }
        P::StopRequest(r) => {
            session::stop(&r.session_id)?;
            log("profiling.stop", Some(&r.session_id), None);
            P::StopResponse(ProfilingStopResponse { session_id: r.session_id })
        }
        P::ActiveInfoRequest(_) => {
            P::ActiveInfoResponse(ProfilingActiveInfoResponse { info: session::active() })
        }
        P::SessionsRequest(_) => {
            let entries = PROFILE_STORAGE.list_sessions(&node_id).await?;
            let entries = entries.into_iter().map(entry).collect();
            P::SessionsResponse(ProfilingSessionsResponse { node_id, entries })
        }
        P::ReportRequest(r) => {
            let report = PROFILE_STORAGE.read_report(&node_id, &r.session_id).await?;
            P::ReportResponse(ProfilingReportResponse { report })
        }
        P::DeleteRequest(r) => {
            PROFILE_STORAGE.delete_session(&node_id, &r.session_id).await?;
            log("profiling.delete", Some(&r.session_id), None);
            P::DeleteResponse(ProfilingDeleteResponse { session_id: r.session_id, deleted: true })
        }
        P::DownloadRequest(r) => {
            let dir = PROFILE_STORAGE.session_dir_path(&node_id, &r.session_id)?;
            let name = r.session_id.clone();
            let packed = tokio::task::spawn_blocking(move || pack(&dir, &name)).await;
            P::DownloadResponse(ProfilingDownloadResponse {
                filename: format!("profiling-{}.tar.gz", r.session_id),
                session_id: r.session_id,
                tarball_bytes: packed
                    .map_err(blocking)?
                    .map_err(|e| ProtocolError::internal(format!("archive: {e}")))?,
            })
        }
        P::ValidateSudoRequest(r) => {
            let answer = validate(token(r.password)).await;
            log("profiling.validate_sudo", None, Some(format!("reason={}", answer.reason)));
            P::ValidateSudoResponse(answer)
        }
        P::CollectorsStatusRequest(_) => {
            let answer = tokio::task::spawn_blocking(|| {
                let machine = Machine::read();
                ProfilingCollectorsStatusResponse {
                    collectors: session::sources(&machine),
                    age_seconds: 0,
                    programs: tools::list(&machine),
                    install: tools::installing(),
                    machine: machine.info,
                    root: session::is_root(),
                }
            });
            P::CollectorsStatusResponse(answer.await.map_err(blocking)?)
        }
        P::InstallRequest(r) => {
            let password = token(r.elevation_password);
            match &password {
                Some(password) => ElevationRunner::validate_sudo(password)
                    .await
                    .map_err(SessionError::Password)?,
                None if session::is_root() => {}
                None => return Err(ProtocolError::bad_request("profiling.empty")),
            }
            let started =
                tools::install(&r.programs, password).map_err(ProtocolError::bad_request)?;
            if started {
                log("profiling.install", None, Some(r.programs.join(", ")));
            }
            P::InstallResponse(ProfilingInstallResponse { started })
        }
        _ => return Err(ProtocolError::bad_request("expected a profiling request")),
    })
}

fn entry(e: SessionEntry) -> ProfilingSessionEntry {
    ProfilingSessionEntry {
        session_id: e.session_id,
        label: e.label,
        started_at: e.started_at,
        duration_ns: e.duration_ns,
        kind: match e.kind {
            SessionKind::MultiSource => "multi_source".into(),
        },
        collectors_used: e.collectors_used,
        size_bytes: e.size_bytes,
    }
}

fn pack(dir: &std::path::Path, name: &str) -> std::io::Result<Vec<u8>> {
    let to = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(to);
    tar.append_dir_all(name, dir)?;
    tar.into_inner()?.finish()
}

async fn validate(password: Option<ElevationToken>) -> ProfilingValidateSudoResponse {
    let (reason, message) = match password {
        None if session::is_root() => ("not_needed", String::new()),
        None => ("empty", String::new()),
        Some(password) => match ElevationRunner::validate_sudo(&password).await {
            Ok(()) => ("ok", String::new()),
            Err(e) => (e.reason(), e.to_string()),
        },
    };
    ProfilingValidateSudoResponse {
        ok: matches!(reason, "ok" | "not_needed"),
        message,
        reason: reason.into(),
    }
}

/// Stops a service and starts it again, so that its work on the cards is seen
/// from the first moment.
async fn restart(ctx: HandlerContext, service_id: i64) {
    let ask = |payload| MessageBody::ServiceBody(payload);
    let stop = ServicePauseRequest { service_id, paused: true, node_id: None };
    let start = ServiceStartRequest { service_id, node_id: None };
    let stopped = service_pause(&ask(ServicePayload::ReqPause(stop)), &ctx).await;
    let started = service_start(&ask(ServicePayload::ReqStart(start)), &ctx).await;
    for (what, answer) in [("stop", stopped), ("start", started)] {
        let why = match answer {
            Ok(MessageBody::ServiceBody(ServicePayload::ResPause(r))) => r.error,
            Ok(MessageBody::ServiceBody(ServicePayload::ResStart(r))) => r.error,
            Ok(_) => None,
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = why {
            tracing::warn!(service_id, "restart for a measurement, {what}: {why}");
        }
    }
}

macro_rules! also_as {
    ($($variant:literal => $metric:literal),+ $(,)?) => {$(
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::Admin,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_profiling_dispatch,
            }
        }
    )+};
}

also_as! {
    "ProfilingStartRequest" => "tentaflow_ws_handler_profiling_start",
    "ProfilingStopRequest" => "tentaflow_ws_handler_profiling_stop",
    "ProfilingSessionsRequest" => "tentaflow_ws_handler_profiling_sessions",
    "ProfilingReportRequest" => "tentaflow_ws_handler_profiling_report",
    "ProfilingDeleteRequest" => "tentaflow_ws_handler_profiling_delete",
    "ProfilingDownloadRequest" => "tentaflow_ws_handler_profiling_download",
    "ProfilingActiveInfoRequest" => "tentaflow_ws_handler_profiling_active_info",
    "ProfilingValidateSudoRequest" => "tentaflow_ws_handler_profiling_validate_sudo",
    "ProfilingCollectorsStatusRequest" => "tentaflow_ws_handler_profiling_collectors_status",
    "ProfilingInstallRequest" => "tentaflow_ws_handler_profiling_install",
}
