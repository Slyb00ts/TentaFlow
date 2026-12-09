// =============================================================================
// Plik: dispatch/mod.rs
// Opis: Runtime support dla proc-macro dispatcher (#[handler] / #[policy] /
//       #[observed]). Definiuje HandlerMeta, SessionAuthKind i Registry.
//       Handlery rejestruja sie przez `inventory::submit!` (generowane przez
//       macro), Registry iteruje po nich przy starcie i buduje variant_name →
//       HandlerMeta mape.
// =============================================================================

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode, SessionAuth};

/// Boxed future zwracany przez handler. Zunifikowana signatura:
/// sync handlery sa transparentnie owijane przez makro w `async move { ... }`.
pub type HandlerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<MessageBody, ProtocolError>> + Send + 'a>>;

/// Typ pointera rejestrowany w HandlerMeta. Kazdy handler (sync lub async)
/// przez makro produkuje funkcje o tej signaturze zwracajaca boxed future.
pub type HandlerDispatchFn = for<'a> fn(&'a MessageBody, &'a HandlerContext) -> HandlerFuture<'a>;

pub mod addon_document_upload;
pub mod addon_perm_broadcast;
pub mod app_gate;
pub mod app_route;
pub mod audit_broadcast;
pub mod benchmark;
pub mod bus;
#[cfg(feature = "camera")]
pub mod camera_admin;
#[cfg(feature = "camera")]
pub mod camera_detections;
pub mod code_studio;
pub mod tentanas;
pub mod tentavm;
pub mod compliance_admin;
pub mod environment;
pub mod events_browser;
pub mod handlers;
pub mod legal_admin;
pub mod meeting_live_broadcast;
pub mod mesh_write_handlers;
pub mod metrics;
pub mod ml_studio;
pub mod ml_studio_remote_import;
pub mod model_conversion;
pub mod model_metrics;
pub mod processes;
pub mod project_studio;
pub mod provider_account;
pub mod maps;
pub mod robot_cloud;
pub mod recorder;
pub mod resume_token;
pub mod robots;
pub mod org_structure;
pub mod role_catalog;
pub mod run_events;
pub mod sla;
pub mod state;
pub mod storage_admin;
pub mod stream;
pub mod stream_handlers;
pub mod subscription;
pub mod system_event_broadcast;
pub mod tentaquant;
pub mod token_usage;
pub mod ui_cbor_broadcast;
pub mod ui_channel;
pub mod vision_import;

pub use state::AppState;

#[cfg(test)]
mod bench;

// =============================================================================
// Kontekst handlera - przekazywany do dispatch_fn
// =============================================================================

/// Where the request being handled entered this node.
///
/// The distinction is an authorization input, not telemetry: a change that has
/// no cryptographic proof of its author (the organization's first operator node
/// is the case that forced this) may be accepted from a session held on THIS
/// node and from nowhere else. `SessionAuth` alone cannot answer that - the same
/// user session travels to another node inside a forwarded request, where it
/// means "someone else's dashboard asked us to", not "an admin is sitting here".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestOrigin {
    /// A session on this node - the binary WS entrypoint, or a call this node
    /// started itself. The JWT is minted per node, so "a session on this node"
    /// is exactly what the dashboard socket proves.
    Local,
    /// Relayed from another fleet node through `dispatch::app_route`. Carries
    /// the forwarding node's id so a refusal can name it.
    Forwarded { origin_node_id: String },
}

impl RequestOrigin {
    /// True only for a session held on this node. Written as a method so a
    /// caller cannot spell the check as `!= Forwarded` and silently admit a
    /// third origin added later.
    pub fn is_local(&self) -> bool {
        matches!(self, RequestOrigin::Local)
    }
}

/// Informacje o sesji dostarczone handlerowi: kto prosil, jakim sposobem,
/// z jakim correlation_id, plus shared AppState dla dostepu do DB/Router/itd.
#[derive(Clone)]
pub struct HandlerContext {
    /// SessionAuth ustalony raz przy WSS handshake.
    pub session: SessionAuth,
    /// Correlation_id dla tracing/spans.
    pub correlation_id: u64,
    /// Per-WS-connection unique identifier. Used as a key in the UI session
    /// registry so panel lifecycle state is scoped to the originating socket.
    pub connection_id: u64,
    /// Connection-scoped resume secret (HMAC key dla resume token verify).
    pub resume_secret: Option<std::sync::Arc<Vec<u8>>>,
    /// Shared resources serwera (DB, Router, MeshPeerStore, ...).
    pub state: std::sync::Arc<state::AppState>,
    /// F2 P1.b - per-request org snapshot. `None` for paths without a user
    /// session (mesh handlers, anonymous endpoints, system-initiated calls);
    /// handlers that need org scoping must check this is `Some` and reject
    /// otherwise. Threaded in by the WS binary entrypoint after session
    /// resolve; mesh / test handlers leave it `None`.
    pub org_context: Option<crate::services::rbac::OrgContext>,
    /// How this request reached the node - see `RequestOrigin`.
    pub origin: RequestOrigin,
}

// =============================================================================
// Rodzaj autoryzacji wymaganej przez handler
// =============================================================================

/// Minimum wymaganej autoryzacji sesji dla wywolania handlera.
/// Porownujemy ORDINAL - wyzszy tier implikuje nizszy (UserSession akceptuje Anonymous fallback? NIE;
/// sprawdzamy DOKLADNA zgodnosc lub wyzszy tier wg tabeli matches()).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAuthKind {
    Anonymous,
    ApiKey,
    UserSession,
    /// PowerUser = UserSession z rola "power_user" LUB "admin".
    /// Flow Builder, reguly TTS/PII, prompty.
    PowerUser,
    /// Admin = UserSession z rola "admin".
    Admin,
    MeshTrust,
}

impl SessionAuthKind {
    /// Czy sesja spelnia minimalny tier wymagany przez handler.
    /// Polityka:
    /// - Anonymous: KAZDA sesja OK (publiczne endpointy, np. ModelList).
    /// - ApiKey: wymaga ApiKey LUB UserSession LUB MeshTrust.
    /// - UserSession: wymaga UserSession (dowolny role).
    /// - PowerUser: wymaga UserSession z role="power_user" albo "admin".
    /// - Admin: wymaga UserSession z role="admin" (Zero Trust, role z DB).
    /// - MeshTrust: wymaga MeshTrust (mesh peer-only).
    pub fn session_satisfies(&self, session: &SessionAuth) -> bool {
        match self {
            SessionAuthKind::Anonymous => true,
            SessionAuthKind::ApiKey => matches!(
                session,
                SessionAuth::ApiKey { .. }
                    | SessionAuth::UserSession { .. }
                    | SessionAuth::MeshTrust { .. }
            ),
            SessionAuthKind::UserSession => matches!(session, SessionAuth::UserSession { .. }),
            SessionAuthKind::PowerUser => matches!(
                session,
                SessionAuth::UserSession { role: Some(r), .. } if r == "admin" || r == "power_user"
            ),
            SessionAuthKind::Admin => matches!(
                session,
                SessionAuth::UserSession { role: Some(r), .. } if r == "admin"
            ),
            SessionAuthKind::MeshTrust => matches!(session, SessionAuth::MeshTrust { .. }),
        }
    }
}

// =============================================================================
// HandlerMeta - jeden wpis per handler
// =============================================================================

/// Metadata pojedynczego handlera, rejestrowane przez `#[handler]` macro przez
/// `inventory::submit!`. Linker laczy wszystkie rejestracje w jedna kolekcje.
pub struct HandlerMeta {
    /// Nazwa variantu MessageBody, np. "ModelListRequest".
    pub variant_name: &'static str,
    /// Wersja od ktorej handler jest dostepny (major.minor SemVer).
    pub since_major: u8,
    pub since_minor: u8,
    /// Minimalny tier autoryzacji (z `#[policy(...)]`).
    pub required_auth: SessionAuthKind,
    /// Nazwa metryki dla tego handlera.
    pub metric_name: &'static str,
    /// Wskaznik do funkcji handlera. Zunifikowana async signatura - sync
    /// handlery sa owijane przez makro w `Box::pin(async move { ... })`.
    pub dispatch_fn: HandlerDispatchFn,
}

inventory::collect!(HandlerMeta);

// =============================================================================
// Registry - cache variant_name → HandlerMeta
// =============================================================================

static REGISTRY: OnceLock<HashMap<&'static str, &'static HandlerMeta>> = OnceLock::new();

/// Buduje (lub zwraca cached) rejestr handlerow. Wolane lazy przy pierwszym dispatchu.
fn registry() -> &'static HashMap<&'static str, &'static HandlerMeta> {
    REGISTRY.get_or_init(|| {
        inventory::iter::<HandlerMeta>()
            .map(|h| (h.variant_name, h))
            .collect()
    })
}

/// Wyszukuje handler po nazwie variantu (np. "ModelListRequest").
pub fn find(variant_name: &str) -> Option<&'static HandlerMeta> {
    registry().get(variant_name).copied()
}

/// Liczba zarejestrowanych handlerow (debug/observability).
pub fn handler_count() -> usize {
    registry().len()
}

/// Iterator po wszystkich zarejestrowanych handlerach (dla admin UI / docs).
pub fn all_handlers() -> impl Iterator<Item = &'static HandlerMeta> {
    registry().values().copied()
}

// =============================================================================
// Dispatch helper - glowny entry point dla ws_binary
// =============================================================================

pub fn check_password_rotation(
    body: &MessageBody,
    ctx: &HandlerContext,
) -> Result<(), ProtocolError> {
    let SessionAuth::UserSession { user_id, role } = &ctx.session else {
        return Ok(());
    };
    if matches!(
        body,
        MessageBody::AuthMeRequest
            | MessageBody::AuthLoginRequestBody(_)
            | MessageBody::AuthPasswordChangeRequest { .. }
            | MessageBody::MetaHeartbeat { .. }
            | MessageBody::MetaSchemaVersionCheck { .. }
    ) {
        return Ok(());
    }
    let user = crate::db::repository::get_user_account_by_id(
        &ctx.state.db,
        &uuid::Uuid::from_bytes(*user_id).to_string(),
    )
    .map_err(|e| ProtocolError::internal(e.to_string()))?
    .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "account unavailable"))?;
    if !user.is_active {
        return Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "account is disabled",
        ));
    }
    // Synced accounts have no local password; the issuer already admitted the signed actor.
    let forwarded_without_local_password = user.password_hash
        == "!synced-account-no-local-password!"
        && crate::code_studio::remote_proxy::current_remote_origin_id().is_some();
    if (user.must_change_password && !forwarded_without_local_password)
        || role.as_deref() == Some("password_change_required")
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "password change required",
        ));
    }
    Ok(())
}

/// Test-only: makes the context's session a REAL, active, non-rotating account
/// in the context's own database.
///
/// `dispatch()` runs `check_password_rotation` before any policy gate, so a
/// fixture session whose `user_id` has no `user_accounts` row is refused with
/// `AuthRequired: account unavailable` - every per-handler assertion behind it
/// (policy denial, NotFound, the handler's own answer) would then never be
/// reached. Fixtures call this once the session is final.
#[cfg(test)]
pub(crate) fn seed_session_account(ctx: &HandlerContext) {
    let SessionAuth::UserSession { user_id, role } = &ctx.session else {
        return;
    };
    let id = uuid::Uuid::from_bytes(*user_id).to_string();
    let role = role.as_deref().unwrap_or("user");
    ctx.state
        .db
        .write()
        .expect("test db writer")
        .execute(
            "INSERT OR REPLACE INTO user_accounts \
             (id, username, password_hash, display_name, is_active, is_admin, \
              must_change_password, role) \
             VALUES (?1, ?1, '', ?1, 1, ?2, 0, ?3)",
            rusqlite::params![id, i64::from(role == "admin"), role],
        )
        .expect("seed fixture account");
}

/// Runs a synchronous handler body. Such handlers do blocking SQLite and mutex
/// work; on a multi-thread runtime `block_in_place` hands the worker's queue to
/// another thread meanwhile, so one slow handler cannot stall every other task
/// (including the lightweight requests that must stay responsive). A
/// current-thread runtime (tests) has nobody to hand over to and runs inline.
pub fn run_sync_handler<R>(f: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// Wybiera handler po wariancie MessageBody, sprawdza policy, wola dispatch_fn.
/// Zwraca (response_body, is_error_flag_needed). Signatura jest async -
/// sync handlery sa owijane w `async move` przez makro `#[handler]`.
pub async fn dispatch(body: &MessageBody, ctx: &HandlerContext) -> (MessageBody, bool) {
    if let Err(error) = check_password_rotation(body, ctx) { return (MessageBody::Error(error), true); }
    let variant_name = variant_name_of(body);
    let Some(handler) = find(variant_name) else {
        return (
            MessageBody::Error(ProtocolError {
                code: ProtocolErrorCode::NotImplemented,
                message: format!("no handler registered for {}", variant_name),
                trace_id: None,
            }),
            true,
        );
    };

    if !handler.required_auth.session_satisfies(&ctx.session) {
        return (
            MessageBody::Error(ProtocolError {
                code: ProtocolErrorCode::PolicyDenied,
                message: format!(
                    "{} requires {:?} session",
                    variant_name, handler.required_auth
                ),
                trace_id: None,
            }),
            true,
        );
    }

    // Opt-in recording: jesli recorder zainicjalizowany (TENTAFLOW_TRACE_WSS=1),
    // zapisuje incoming frame. P1 FIX: dla sensitive variantow body jest empty
    // (variant name + correlation_id wystarczaja do audit, tresc by exposowala
    // hasla/tokeny do SQLite recordera).
    if let Some(rec) = recorder::global() {
        let body_bytes = if is_sensitive_variant(body) {
            Vec::new()
        } else {
            tentaflow_protocol::cbor::encode(body).unwrap_or_default()
        };
        let flags: u8 = if is_sensitive_variant(body) {
            0b1000_0000
        } else {
            0
        };
        rec.record(
            recorder::Direction::Incoming,
            ctx.correlation_id,
            0,
            variant_name,
            flags,
            &body_bytes,
        );
    }

    let timer = metrics::Timer::start(handler.variant_name);
    let fut = (handler.dispatch_fn)(body, ctx);
    let result = match fut.await {
        Ok(response) => {
            let is_err = matches!(response, MessageBody::Error(_));
            (response, is_err)
        }
        Err(err) => (MessageBody::Error(err), true),
    };
    timer.finish(result.1);

    if let Some(rec) = recorder::global() {
        let body_bytes = if is_sensitive_variant(&result.0) {
            Vec::new()
        } else {
            tentaflow_protocol::cbor::encode(&result.0).unwrap_or_default()
        };
        let resp_variant_name = variant_name_of(&result.0);
        // Bit 0 = is_error, bit 7 = body_redacted (sensitive variant)
        let mut flags: u8 = if result.1 { 0b0000_0001 } else { 0 };
        if is_sensitive_variant(&result.0) {
            flags |= 0b1000_0000;
        }
        rec.record(
            recorder::Direction::Outgoing,
            ctx.correlation_id,
            0,
            resp_variant_name,
            flags,
            &body_bytes,
        );
    }

    result
}

/// Czy body tego variantu zawiera sekrety ktorych NIE wolno logowac do recordera.
/// Recorder w dispatch::dispatch() sprawdza te funkcje; gdy true, zapisuje pusty
/// body + flag marker zeby audit wiedzial ze byl frame, ale tresci nie ma.
///
/// Secrets list (P1 fix):
///   - AuthLoginRequest: plaintext password
///   - AuthLoginResponse: JWT token (short-lived, ale still bearer)
///   - ApiKeyCreateResponse: plaintext "shown only once" token
///   - SettingsUpdateRequest: potencjalnie is_secret=true entries
fn is_sensitive_variant(body: &MessageBody) -> bool {
    if matches!(
        body,
        MessageBody::AuthLoginRequestBody(_)
            | MessageBody::AuthPasswordChangeRequest { .. }
            | MessageBody::AuthLoginResponseBody(_)
            | MessageBody::ApiKeyCreateResponseBody(_)
            | MessageBody::SettingsUpdateRequestBody(_)
            | MessageBody::AddonConfigSetRequestBody(_)
            | MessageBody::AddonInstallRequestBody(_)
            // Request: vendor account password. Response: per-robot LAN keys.
            | MessageBody::RobotCloudBody(_)
    ) {
        return true;
    }
    // CameraAdminBody:AddOnvifRequest carries plaintext ONVIF user+password.
    if matches!(
        body,
        MessageBody::CameraAdminBody(tentaflow_protocol::CameraAdminPayload::AddOnvifRequest(_))
    ) {
        return true;
    }
    // CameraAdminBody:FrameUrlResponse carries a signed `/frames/<ref>?token=...`
    // URL whose query string includes a live HMAC token. With
    // `TENTAFLOW_TRACE_WSS=1` an attacker reading trace logs could lift the
    // token wire and replay the download within the (up to 300 s) TTL.
    if matches!(
        body,
        MessageBody::CameraAdminBody(tentaflow_protocol::CameraAdminPayload::FrameUrlResponse(_))
    ) {
        return true;
    }
    // VisionImportBody fetch/import requests carry a plaintext `api_key` used to
    // pull a model bundle from an unpaired instance. With `TENTAFLOW_TRACE_WSS=1`
    // an attacker reading trace logs could lift the key.
    if matches!(
        body,
        MessageBody::VisionImportBody(
            tentaflow_protocol::VisionImportPayload::FetchManifestRequest(_)
                | tentaflow_protocol::VisionImportPayload::ImportRequest(_)
        )
    ) {
        return true;
    }
    // LegalAdminBody:GenerateResponse carries a fully-formed signed download
    // URL whose query string includes a live HMAC token. With
    // `TENTAFLOW_TRACE_WSS=1` an attacker reading trace logs could lift the
    // token wire and replay the download within the 1 h TTL.
    matches!(
        body,
        MessageBody::LegalAdminBody(tentaflow_protocol::LegalAdminPayload::GenerateResponse(_))
    )
}

/// Mapuje MessageBody enum discriminant na string nazwe wariantu. Musi byc
/// zgodne z nazwami przekazywanymi do `#[handler(variant = "...")]`.
/// Pub(crate) zeby ws_binary mogl uzyc dla streaming dispatch.
pub fn variant_name_of(body: &MessageBody) -> &'static str {
    match body {
        MessageBody::MetaSchemaVersionCheck { .. } => "MetaSchemaVersionCheck",
        MessageBody::MetaSchemaVersionAck { .. } => "MetaSchemaVersionAck",
        MessageBody::MetaHeartbeat { .. } => "MetaHeartbeat",
        MessageBody::MetaCancelStream => "MetaCancelStream",
        MessageBody::ModelListRequest => "ModelListRequest",
        MessageBody::ModelListResponse { .. } => "ModelListResponse",
        MessageBody::ApiKeyListRequest => "ApiKeyListRequest",
        MessageBody::ApiKeyListResponse { .. } => "ApiKeyListResponse",
        MessageBody::ApiKeyCreateRequestBody(_) => "ApiKeyCreateRequest",
        MessageBody::ApiKeyCreateResponseBody(_) => "ApiKeyCreateResponse",
        MessageBody::ApiKeyRevokeRequest { .. } => "ApiKeyRevokeRequest",
        MessageBody::ApiKeyRevokeResponse { .. } => "ApiKeyRevokeResponse",
        MessageBody::AuthLoginRequestBody(_) => "AuthLoginRequest",
        MessageBody::AuthLoginResponseBody(_) => "AuthLoginResponse",
        MessageBody::AuthMeRequest => "AuthMeRequest",
        MessageBody::AuthPasswordChangeRequest { .. } => "AuthPasswordChangeRequest",
        MessageBody::AuthPasswordChangeResponse => "AuthPasswordChangeResponse",
        MessageBody::AuthMeResponseBody(_) => "AuthMeResponse",
        MessageBody::MePreferencesGetRequestBody(_) => "MePreferencesGetRequest",
        MessageBody::MePreferencesGetResponseBody(_) => "MePreferencesGetResponse",
        MessageBody::MePreferencesUpdateRequestBody(_) => "MePreferencesUpdateRequest",
        MessageBody::MePreferencesUpdateResponseBody(_) => "MePreferencesUpdateResponse",
        MessageBody::ChatStreamRequestBody(_) => "ChatStreamRequest",
        MessageBody::ChatStreamChunkBody(_) => "ChatStreamChunk",
        MessageBody::ChatStreamEndBody(_) => "ChatStreamEnd",
        MessageBody::FlowInvokeRequestBody(_) => "FlowInvokeRequest",
        MessageBody::FlowInvokeChunkBody(_) => "FlowInvokeChunk",
        MessageBody::FlowInvokeEndBody(_) => "FlowInvokeEnd",
        MessageBody::TranslateBody(p) => match p {
            tentaflow_protocol::TranslatePayload::Req(_) => "TranslateRequest",
            tentaflow_protocol::TranslatePayload::Res(_) => "TranslateResponse",
        },
        MessageBody::ClusterListRequest => "ClusterListRequest",
        MessageBody::ClusterListResponseBody(_) => "ClusterListResponse",
        MessageBody::ClusterDetailRequestBody(_) => "ClusterDetailRequest",
        MessageBody::ClusterDetailResponseBody(_) => "ClusterDetailResponse",
        MessageBody::ClusterCreateRequestBody(_) => "ClusterCreateRequest",
        MessageBody::ClusterCreateResponseBody(_) => "ClusterCreateResponse",
        MessageBody::ClusterUpdateRequestBody(_) => "ClusterUpdateRequest",
        MessageBody::ClusterUpdateResponseBody(_) => "ClusterUpdateResponse",
        MessageBody::ClusterDeleteRequestBody(_) => "ClusterDeleteRequest",
        MessageBody::ClusterDeleteResponseBody(_) => "ClusterDeleteResponse",
        MessageBody::ClusterAddMemberRequestBody(_) => "ClusterAddMemberRequest",
        MessageBody::ClusterAddMemberResponseBody(_) => "ClusterAddMemberResponse",
        MessageBody::ClusterRemoveMemberRequestBody(_) => "ClusterRemoveMemberRequest",
        MessageBody::ClusterRemoveMemberResponseBody(_) => "ClusterRemoveMemberResponse",
        MessageBody::ClusterProbeStreamRequestBody(_) => "ClusterProbeStreamRequest",
        MessageBody::ClusterProbeStreamChunkBody(_) => "ClusterProbeStreamChunk",
        MessageBody::ClusterProbeStreamEndBody(_) => "ClusterProbeStreamEnd",
        MessageBody::ClusterRdmaConfigureRequestBody(_) => "ClusterRdmaConfigureRequest",
        MessageBody::ClusterRdmaConfigureResponseBody(_) => "ClusterRdmaConfigureResponse",
        MessageBody::ClusterDeployRequestBody(_) => "ClusterDeployRequest",
        MessageBody::ClusterDeployResponseBody(_) => "ClusterDeployResponse",
        MessageBody::ClusterDeployStopRequestBody(_) => "ClusterDeployStopRequest",
        MessageBody::ClusterDeployStopResponseBody(_) => "ClusterDeployStopResponse",
        MessageBody::MeshPeersListRequest => "MeshPeersListRequest",
        MessageBody::MeshPeersListResponse { .. } => "MeshPeersListResponse",
        MessageBody::MeshPairInitRequestBody(_) => "MeshPairInitRequest",
        MessageBody::MeshPairInitResponseBody(_) => "MeshPairInitResponse",
        MessageBody::MeshTrustEventBody(p) => match p {
            tentaflow_protocol::MeshTrustEventPayload::Revoked(_) => "MeshTrustRevoked",
            tentaflow_protocol::MeshTrustEventPayload::KeysSync(_) => "MeshTrustedKeysSync",
        },
        MessageBody::ProfilingBody(p) => match p {
            tentaflow_protocol::ProfilingPayload::StartRequest(_) => "ProfilingStartRequest",
            tentaflow_protocol::ProfilingPayload::StartResponse(_) => "ProfilingStartResponse",
            tentaflow_protocol::ProfilingPayload::StopRequest(_) => "ProfilingStopRequest",
            tentaflow_protocol::ProfilingPayload::StopResponse(_) => "ProfilingStopResponse",
            tentaflow_protocol::ProfilingPayload::SessionsRequest(_) => "ProfilingSessionsRequest",
            tentaflow_protocol::ProfilingPayload::SessionsResponse(_) => {
                "ProfilingSessionsResponse"
            }
            tentaflow_protocol::ProfilingPayload::ReportRequest(_) => "ProfilingReportRequest",
            tentaflow_protocol::ProfilingPayload::ReportResponse(_) => "ProfilingReportResponse",
            tentaflow_protocol::ProfilingPayload::DeleteRequest(_) => "ProfilingDeleteRequest",
            tentaflow_protocol::ProfilingPayload::DeleteResponse(_) => "ProfilingDeleteResponse",
            tentaflow_protocol::ProfilingPayload::DownloadRequest(_) => "ProfilingDownloadRequest",
            tentaflow_protocol::ProfilingPayload::DownloadResponse(_) => {
                "ProfilingDownloadResponse"
            }
            tentaflow_protocol::ProfilingPayload::ActiveInfoRequest(_) => {
                "ProfilingActiveInfoRequest"
            }
            tentaflow_protocol::ProfilingPayload::ActiveInfoResponse(_) => {
                "ProfilingActiveInfoResponse"
            }
            tentaflow_protocol::ProfilingPayload::ValidateSudoRequest(_) => {
                "ProfilingValidateSudoRequest"
            }
            tentaflow_protocol::ProfilingPayload::ValidateSudoResponse(_) => {
                "ProfilingValidateSudoResponse"
            }
            tentaflow_protocol::ProfilingPayload::CollectorsStatusRequest(_) => {
                "ProfilingCollectorsStatusRequest"
            }
            tentaflow_protocol::ProfilingPayload::CollectorsStatusResponse(_) => {
                "ProfilingCollectorsStatusResponse"
            }
        },
        MessageBody::CameraAdminBody(p) => match p {
            tentaflow_protocol::CameraAdminPayload::DiscoverRequest(_) => "CameraDiscoverRequest",
            tentaflow_protocol::CameraAdminPayload::DiscoverResponse(_) => "CameraDiscoverResponse",
            tentaflow_protocol::CameraAdminPayload::AddOnvifRequest(_) => "CameraAddOnvifRequest",
            tentaflow_protocol::CameraAdminPayload::AddOnvifResponse(_) => "CameraAddOnvifResponse",
            tentaflow_protocol::CameraAdminPayload::FrameUrlRequest(_) => "CameraFrameUrlRequest",
            tentaflow_protocol::CameraAdminPayload::FrameUrlResponse(_) => "CameraFrameUrlResponse",
            tentaflow_protocol::CameraAdminPayload::DetectionsSubscribeRequest(_) => {
                "CameraDetectionsSubscribeRequest"
            }
            tentaflow_protocol::CameraAdminPayload::DetectionsFrame(_) => "CameraDetectionsFrame",
        },
        MessageBody::LegalAdminBody(p) => match p {
            tentaflow_protocol::LegalAdminPayload::ListRequest(_) => "LegalDocumentsListRequest",
            tentaflow_protocol::LegalAdminPayload::ListResponse(_) => "LegalDocumentsListResponse",
            tentaflow_protocol::LegalAdminPayload::GenerateRequest(_) => {
                "LegalDocumentGenerateRequest"
            }
            tentaflow_protocol::LegalAdminPayload::GenerateResponse(_) => {
                "LegalDocumentGenerateResponse"
            }
            tentaflow_protocol::LegalAdminPayload::RevokeRequest(_) => "LegalDocumentRevokeRequest",
            tentaflow_protocol::LegalAdminPayload::RevokeResponse(_) => {
                "LegalDocumentRevokeResponse"
            }
        },
        MessageBody::ComplianceAdminBody(p) => match p {
            tentaflow_protocol::ComplianceAdminPayload::ListDataCategoriesRequest => {
                "ComplianceDataCategoriesListRequest"
            }
            tentaflow_protocol::ComplianceAdminPayload::ListDataCategoriesResponse { .. } => {
                "ComplianceDataCategoriesListResponse"
            }
            tentaflow_protocol::ComplianceAdminPayload::ListRetentionPoliciesRequest => {
                "ComplianceRetentionPoliciesListRequest"
            }
            tentaflow_protocol::ComplianceAdminPayload::ListRetentionPoliciesResponse {
                ..
            } => "ComplianceRetentionPoliciesListResponse",
            tentaflow_protocol::ComplianceAdminPayload::ListAiEventsRequest(_) => {
                "ComplianceAiEventsListRequest"
            }
            tentaflow_protocol::ComplianceAdminPayload::ListAiEventsResponse { .. } => {
                "ComplianceAiEventsListResponse"
            }
        },
        MessageBody::StreamBody(p) => match p {
            tentaflow_protocol::StreamPayload::SubscribeRequest(_) => "StreamSubscribeRequest",
            tentaflow_protocol::StreamPayload::SubscribeResponse(_) => "StreamSubscribeResponse",
            tentaflow_protocol::StreamPayload::Frame(_) => "StreamFrame",
            tentaflow_protocol::StreamPayload::CloseRequest(_) => "StreamCloseRequest",
            tentaflow_protocol::StreamPayload::Closed(_) => "StreamClosed",
        },
        MessageBody::SubscribeResumeRequest { .. } => "SubscribeResumeRequest",
        MessageBody::SubscribeResumeAck { .. } => "SubscribeResumeAck",
        MessageBody::SubscribeResumeOffer { .. } => "SubscribeResumeOffer",
        MessageBody::ModelDetailRequest { .. } => "ModelDetailRequest",
        MessageBody::ModelDetailResponse(_) => "ModelDetailResponse",
        MessageBody::ModelInstallRequestBody(_) => "ModelInstallRequest",
        MessageBody::ModelInstallResponse { .. } => "ModelInstallResponse",
        MessageBody::ModelDeleteRequest { .. } => "ModelDeleteRequest",
        MessageBody::ModelDeleteResponse { .. } => "ModelDeleteResponse",
        MessageBody::HubEngineListRequest => "HubEngineListRequest",
        MessageBody::HubEngineListResponse { .. } => "HubEngineListResponse",
        MessageBody::HubModelSearchRequest { .. } => "HubModelSearchRequest",
        MessageBody::HubModelSearchResponse { .. } => "HubModelSearchResponse",
        MessageBody::HubDownloadProgressBody(_) => "HubDownloadProgress",
        MessageBody::SchedulerBody(p) => match p {
            tentaflow_protocol::SchedulerPayload::JobsListRequest(_) => "SchedulerJobsListRequest",
            tentaflow_protocol::SchedulerPayload::JobsListResponse(_) => {
                "SchedulerJobsListResponse"
            }
            tentaflow_protocol::SchedulerPayload::ActionsListRequest(_) => {
                "SchedulerActionsListRequest"
            }
            tentaflow_protocol::SchedulerPayload::ActionsListResponse(_) => {
                "SchedulerActionsListResponse"
            }
            tentaflow_protocol::SchedulerPayload::RunsListRequest(_) => "SchedulerRunsListRequest",
            tentaflow_protocol::SchedulerPayload::RunsListResponse(_) => {
                "SchedulerRunsListResponse"
            }
            tentaflow_protocol::SchedulerPayload::JobUpsertRequest(_) => {
                "SchedulerJobUpsertRequest"
            }
            tentaflow_protocol::SchedulerPayload::JobUpsertResponse(_) => {
                "SchedulerJobUpsertResponse"
            }
            tentaflow_protocol::SchedulerPayload::JobDeleteRequest(_) => {
                "SchedulerJobDeleteRequest"
            }
            tentaflow_protocol::SchedulerPayload::JobDeleteResponse(_) => {
                "SchedulerJobDeleteResponse"
            }
            tentaflow_protocol::SchedulerPayload::JobRunNowRequest(_) => {
                "SchedulerJobRunNowRequest"
            }
            tentaflow_protocol::SchedulerPayload::JobRunNowResponse(_) => {
                "SchedulerJobRunNowResponse"
            }
        },
        MessageBody::AddonDocumentBody(p) => match p {
            tentaflow_protocol::AddonDocumentPayload::UploadChunkRequest(_) => {
                "AddonDocumentUploadChunkRequest"
            }
            tentaflow_protocol::AddonDocumentPayload::UploadChunkResponse(_) => {
                "AddonDocumentUploadChunkResponse"
            }
        },
        MessageBody::MlStudioBody(p) => match p {
            tentaflow_protocol::MlStudioPayload::ProjectsListRequest(_) => {
                "MlStudioProjectsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectsListResponse(_) => {
                "MlStudioProjectsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectCreateRequest(_) => {
                "MlStudioProjectCreateRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectCreateResponse(_) => {
                "MlStudioProjectCreateResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectDetailRequest(_) => {
                "MlStudioProjectDetailRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectDetailResponse(_) => {
                "MlStudioProjectDetailResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectTypesListRequest(_) => {
                "MlStudioProjectTypesListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectTypesListResponse(_) => {
                "MlStudioProjectTypesListResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectMembersListRequest(_) => {
                "MlStudioProjectMembersListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectMembersListResponse(_) => {
                "MlStudioProjectMembersListResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectInviteRequest(_) => {
                "MlStudioProjectInviteRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectInviteResponse(_) => {
                "MlStudioProjectInviteResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectMemberRemoveRequest(_) => {
                "MlStudioProjectMemberRemoveRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectMemberRemoveResponse(_) => {
                "MlStudioProjectMemberRemoveResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectMemberRoleSetRequest(_) => {
                "MlStudioProjectMemberRoleSetRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectMemberRoleSetResponse(_) => {
                "MlStudioProjectMemberRoleSetResponse"
            }
            tentaflow_protocol::MlStudioPayload::DatasetUploadRequest(_) => {
                "MlStudioDatasetUploadRequest"
            }
            tentaflow_protocol::MlStudioPayload::DatasetUploadResponse(_) => {
                "MlStudioDatasetUploadResponse"
            }
            tentaflow_protocol::MlStudioPayload::DatasetUploadChunkRequest(_) => {
                "MlStudioDatasetUploadChunkRequest"
            }
            tentaflow_protocol::MlStudioPayload::DatasetUploadChunkResponse(_) => {
                "MlStudioDatasetUploadChunkResponse"
            }
            tentaflow_protocol::MlStudioPayload::DatasetsListRequest(_) => {
                "MlStudioDatasetsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::DatasetsListResponse(_) => {
                "MlStudioDatasetsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::DatasetProfileRequest(_) => {
                "MlStudioDatasetProfileRequest"
            }
            tentaflow_protocol::MlStudioPayload::DatasetProfileResponse(_) => {
                "MlStudioDatasetProfileResponse"
            }
            tentaflow_protocol::MlStudioPayload::DatasetRowsRequest(_) => {
                "MlStudioDatasetRowsRequest"
            }
            tentaflow_protocol::MlStudioPayload::DatasetRowsResponse(_) => {
                "MlStudioDatasetRowsResponse"
            }
            tentaflow_protocol::MlStudioPayload::DatasetRowsSaveRequest(_) => {
                "MlStudioDatasetRowsSaveRequest"
            }
            tentaflow_protocol::MlStudioPayload::DatasetRowsSaveResponse(_) => {
                "MlStudioDatasetRowsSaveResponse"
            }
            tentaflow_protocol::MlStudioPayload::VisionModelPublishRequest(_) => {
                "MlStudioVisionModelPublishRequest"
            }
            tentaflow_protocol::MlStudioPayload::VisionModelPublishResponse(_) => {
                "MlStudioVisionModelPublishResponse"
            }
            tentaflow_protocol::MlStudioPayload::VisionModelsListRequest(_) => {
                "MlStudioVisionModelsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::VisionModelsListResponse(_) => {
                "MlStudioVisionModelsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::VisionModelDeleteRequest(_) => {
                "MlStudioVisionModelDeleteRequest"
            }
            tentaflow_protocol::MlStudioPayload::VisionModelDeleteResponse(_) => {
                "MlStudioVisionModelDeleteResponse"
            }
            tentaflow_protocol::MlStudioPayload::TabularTrainRequest(_) => {
                "MlStudioTabularTrainRequest"
            }
            tentaflow_protocol::MlStudioPayload::TabularTrainResponse(_) => {
                "MlStudioTabularTrainResponse"
            }
            tentaflow_protocol::MlStudioPayload::ResourceGrantCreateRequest(_) => {
                "MlStudioResourceGrantCreateRequest"
            }
            tentaflow_protocol::MlStudioPayload::ResourceGrantCreateResponse(_) => {
                "MlStudioResourceGrantCreateResponse"
            }
            tentaflow_protocol::MlStudioPayload::ResourceGrantsListRequest(_) => {
                "MlStudioResourceGrantsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ResourceGrantsListResponse(_) => {
                "MlStudioResourceGrantsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::ResourceGrantRevokeRequest(_) => {
                "MlStudioResourceGrantRevokeRequest"
            }
            tentaflow_protocol::MlStudioPayload::ResourceGrantRevokeResponse(_) => {
                "MlStudioResourceGrantRevokeResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectResourcesRequest(_) => {
                "MlStudioProjectResourcesRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectResourcesResponse(_) => {
                "MlStudioProjectResourcesResponse"
            }
            tentaflow_protocol::MlStudioPayload::TrainingRunsListRequest(_) => {
                "MlStudioTrainingRunsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::TrainingRunsListResponse(_) => {
                "MlStudioTrainingRunsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::JobsOverviewRequest(_) => {
                "MlStudioJobsOverviewRequest"
            }
            tentaflow_protocol::MlStudioPayload::JobsOverviewResponse(_) => {
                "MlStudioJobsOverviewResponse"
            }
            tentaflow_protocol::MlStudioPayload::ModelsListRequest(_) => {
                "MlStudioModelsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ModelsListResponse(_) => {
                "MlStudioModelsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectGrantsListRequest(_) => {
                "MlStudioProjectGrantsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectGrantsListResponse(_) => {
                "MlStudioProjectGrantsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::FtTrainStartRequest(_) => {
                "MlStudioFtTrainStartRequest"
            }
            tentaflow_protocol::MlStudioPayload::FtTrainStartResponse(_) => {
                "MlStudioFtTrainStartResponse"
            }
            tentaflow_protocol::MlStudioPayload::DistillGenerateRequest(_) => {
                "MlStudioDistillGenerateRequest"
            }
            tentaflow_protocol::MlStudioPayload::DistillGenerateResponse(_) => {
                "MlStudioDistillGenerateResponse"
            }
            tentaflow_protocol::MlStudioPayload::DistillGenerateStatusRequest(_) => {
                "MlStudioDistillGenerateStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::DistillGenerateStatusResponse(_) => {
                "MlStudioDistillGenerateStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::FtTrainStatusRequest(_) => {
                "MlStudioFtTrainStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::FtTrainStatusResponse(_) => {
                "MlStudioFtTrainStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::FtExportRequest(_) => "MlStudioFtExportRequest",
            tentaflow_protocol::MlStudioPayload::FtExportResponse(_) => "MlStudioFtExportResponse",
            tentaflow_protocol::MlStudioPayload::FtExportStatusRequest(_) => {
                "MlStudioFtExportStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::FtExportStatusResponse(_) => {
                "MlStudioFtExportStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::FtDeployRequest(_) => "MlStudioFtDeployRequest",
            tentaflow_protocol::MlStudioPayload::FtDeployResponse(_) => "MlStudioFtDeployResponse",
            tentaflow_protocol::MlStudioPayload::FtChatRequest(_) => "MlStudioFtChatRequest",
            tentaflow_protocol::MlStudioPayload::FtChatResponse(_) => "MlStudioFtChatResponse",
            tentaflow_protocol::MlStudioPayload::RecogTrainStartRequest(_) => {
                "MlStudioRecogTrainStartRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogTrainStartResponse(_) => {
                "MlStudioRecogTrainStartResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogTrainStatusRequest(_) => {
                "MlStudioRecogTrainStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogTrainStatusResponse(_) => {
                "MlStudioRecogTrainStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::ClassifierTrainStartRequest(_) => {
                "MlStudioClassifierTrainStartRequest"
            }
            tentaflow_protocol::MlStudioPayload::ClassifierTrainStartResponse(_) => {
                "MlStudioClassifierTrainStartResponse"
            }
            tentaflow_protocol::MlStudioPayload::OcrTrainStartRequest(_) => {
                "MlStudioOcrTrainStartRequest"
            }
            tentaflow_protocol::MlStudioPayload::OcrTrainStartResponse(_) => {
                "MlStudioOcrTrainStartResponse"
            }
            tentaflow_protocol::MlStudioPayload::TrainCancelRequest(_) => {
                "MlStudioTrainCancelRequest"
            }
            tentaflow_protocol::MlStudioPayload::TrainCancelResponse(_) => {
                "MlStudioTrainCancelResponse"
            }
            tentaflow_protocol::MlStudioPayload::GenericTrainStatusRequest(_) => {
                "MlStudioGenericTrainStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::GenericTrainStatusResponse(_) => {
                "MlStudioGenericTrainStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogDatasetRegisterRequest(_) => {
                "MlStudioRecogDatasetRegisterRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogDatasetRegisterResponse(_) => {
                "MlStudioRecogDatasetRegisterResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogStageMediaRequest(_) => {
                "MlStudioRecogStageMediaRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogStageMediaResponse(_) => {
                "MlStudioRecogStageMediaResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogBuildDatasetRequest(_) => {
                "MlStudioRecogBuildDatasetRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogBuildDatasetResponse(_) => {
                "MlStudioRecogBuildDatasetResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogBuildStatusRequest(_) => {
                "MlStudioRecogBuildStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogBuildStatusResponse(_) => {
                "MlStudioRecogBuildStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogAutolabelRequest(_) => {
                "MlStudioRecogAutolabelRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogAutolabelResponse(_) => {
                "MlStudioRecogAutolabelResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogAutolabelStatusRequest(_) => {
                "MlStudioRecogAutolabelStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogAutolabelStatusResponse(_) => {
                "MlStudioRecogAutolabelStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogDetectRequest(_) => {
                "MlStudioRecogDetectRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogDetectResponse(_) => {
                "MlStudioRecogDetectResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogImagesListRequest(_) => {
                "MlStudioRecogImagesListRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogImagesListResponse(_) => {
                "MlStudioRecogImagesListResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogImageRequest(_) => {
                "MlStudioRecogImageRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogImageResponse(_) => {
                "MlStudioRecogImageResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogSaveAnnotationsRequest(_) => {
                "MlStudioRecogSaveAnnotationsRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogSaveAnnotationsResponse(_) => {
                "MlStudioRecogSaveAnnotationsResponse"
            }
            tentaflow_protocol::MlStudioPayload::SchemaGetRequest(_) => "MlStudioSchemaGetRequest",
            tentaflow_protocol::MlStudioPayload::SchemaGetResponse(_) => {
                "MlStudioSchemaGetResponse"
            }
            tentaflow_protocol::MlStudioPayload::SchemaSaveRequest(_) => {
                "MlStudioSchemaSaveRequest"
            }
            tentaflow_protocol::MlStudioPayload::SchemaSaveResponse(_) => {
                "MlStudioSchemaSaveResponse"
            }
            tentaflow_protocol::MlStudioPayload::LookupDictsListRequest(_) => {
                "MlStudioLookupDictsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::LookupDictsListResponse(_) => {
                "MlStudioLookupDictsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::LookupDictSaveRequest(_) => {
                "MlStudioLookupDictSaveRequest"
            }
            tentaflow_protocol::MlStudioPayload::LookupDictSaveResponse(_) => {
                "MlStudioLookupDictSaveResponse"
            }
            tentaflow_protocol::MlStudioPayload::LookupDictDeleteRequest(_) => {
                "MlStudioLookupDictDeleteRequest"
            }
            tentaflow_protocol::MlStudioPayload::LookupDictDeleteResponse(_) => {
                "MlStudioLookupDictDeleteResponse"
            }
            tentaflow_protocol::MlStudioPayload::ServiceModelsListRequest(_) => {
                "MlStudioServiceModelsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::ServiceModelsListResponse(_) => {
                "MlStudioServiceModelsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectExportStartRequest(_) => {
                "MlStudioProjectExportStartRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectExportStartResponse(_) => {
                "MlStudioProjectExportStartResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectExportStatusRequest(_) => {
                "MlStudioProjectExportStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectExportStatusResponse(_) => {
                "MlStudioProjectExportStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportUploadChunkRequest(_) => {
                "MlStudioProjectImportUploadChunkRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportUploadChunkResponse(_) => {
                "MlStudioProjectImportUploadChunkResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportUploadStatusRequest(_) => {
                "MlStudioProjectImportUploadStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportUploadStatusResponse(_) => {
                "MlStudioProjectImportUploadStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportPreviewRequest(_) => {
                "MlStudioProjectImportPreviewRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportPreviewResponse(_) => {
                "MlStudioProjectImportPreviewResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportApplyRequest(_) => {
                "MlStudioProjectImportApplyRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportApplyResponse(_) => {
                "MlStudioProjectImportApplyResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportStatusRequest(_) => {
                "MlStudioProjectImportStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportStatusResponse(_) => {
                "MlStudioProjectImportStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportCancelRequest(_) => {
                "MlStudioProjectImportCancelRequest"
            }
            tentaflow_protocol::MlStudioPayload::ProjectImportCancelResponse(_) => {
                "MlStudioProjectImportCancelResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecordingsListRequest(_) => {
                "MlStudioRecordingsListRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecordingsListResponse(_) => {
                "MlStudioRecordingsListResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogImportRecordingsRequest(_) => {
                "MlStudioRecogImportRecordingsRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogImportRecordingsResponse(_) => {
                "MlStudioRecogImportRecordingsResponse"
            }
            tentaflow_protocol::MlStudioPayload::RecogImportRecordingsStatusRequest(_) => {
                "MlStudioRecogImportRecordingsStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::RecogImportRecordingsStatusResponse(_) => {
                "MlStudioRecogImportRecordingsStatusResponse"
            }
            tentaflow_protocol::MlStudioPayload::RemoteImportPreviewRequest(_) => {
                "MlStudioRemoteImportPreviewRequest"
            }
            tentaflow_protocol::MlStudioPayload::RemoteImportPreviewResponse(_) => {
                "MlStudioRemoteImportPreviewResponse"
            }
            tentaflow_protocol::MlStudioPayload::RemoteImportStartRequest(_) => {
                "MlStudioRemoteImportStartRequest"
            }
            tentaflow_protocol::MlStudioPayload::RemoteImportStartResponse(_) => {
                "MlStudioRemoteImportStartResponse"
            }
            tentaflow_protocol::MlStudioPayload::RemoteImportStatusRequest(_) => {
                "MlStudioRemoteImportStatusRequest"
            }
            tentaflow_protocol::MlStudioPayload::RemoteImportStatusResponse(_) => {
                "MlStudioRemoteImportStatusResponse"
            }
        },
        MessageBody::RobotsBody(p) => match p {
            tentaflow_protocol::RobotsPayload::ListRequest(_) => "RobotsListRequest",
            tentaflow_protocol::RobotsPayload::ListResponse(_) => "RobotsListResponse",
            tentaflow_protocol::RobotsPayload::ControlRequest(_) => "RobotControlRequest",
            tentaflow_protocol::RobotsPayload::ControlResponse(_) => "RobotControlResponse",
            tentaflow_protocol::RobotsPayload::CameraShareRequest(_) => "RobotCameraShareRequest",
            tentaflow_protocol::RobotsPayload::CameraShareResponse(_) => "RobotCameraShareResponse",
            tentaflow_protocol::RobotsPayload::GeoAnchorSetRequest(_) => "RobotGeoAnchorSetRequest",
            tentaflow_protocol::RobotsPayload::GeoAnchorGetRequest(_) => "RobotGeoAnchorGetRequest",
            tentaflow_protocol::RobotsPayload::GeoAnchorResponse(_) => "RobotGeoAnchorResponse",
        },
        MessageBody::SkillsBody(p) => match p {
            tentaflow_protocol::SkillsPayload::ListRequest(_) => "SkillsListRequest",
            tentaflow_protocol::SkillsPayload::ListResponse(_) => "SkillsListResponse",
            tentaflow_protocol::SkillsPayload::DetailRequest(_) => "SkillsDetailRequest",
            tentaflow_protocol::SkillsPayload::DetailResponse(_) => "SkillsDetailResponse",
            tentaflow_protocol::SkillsPayload::UpsertRequest(_) => "SkillsUpsertRequest",
            tentaflow_protocol::SkillsPayload::UpsertResponse(_) => "SkillsUpsertResponse",
            tentaflow_protocol::SkillsPayload::DeleteRequest(_) => "SkillsDeleteRequest",
            tentaflow_protocol::SkillsPayload::DeleteResponse(_) => "SkillsDeleteResponse",
            tentaflow_protocol::SkillsPayload::ForkRequest(_) => "SkillsForkRequest",
            tentaflow_protocol::SkillsPayload::ForkResponse(_) => "SkillsForkResponse",
            tentaflow_protocol::SkillsPayload::HubSearchRequest(_) => "SkillsHubSearchRequest",
            tentaflow_protocol::SkillsPayload::HubSearchResponse(_) => "SkillsHubSearchResponse",
            tentaflow_protocol::SkillsPayload::HubImportRequest(_) => "SkillsHubImportRequest",
            tentaflow_protocol::SkillsPayload::HubImportResponse(_) => "SkillsHubImportResponse",
            tentaflow_protocol::SkillsPayload::HubApproveRequest(_) => "SkillsHubApproveRequest",
            tentaflow_protocol::SkillsPayload::HubApproveResponse(_) => "SkillsHubApproveResponse",
            tentaflow_protocol::SkillsPayload::HubRejectRequest(_) => "SkillsHubRejectRequest",
            tentaflow_protocol::SkillsPayload::HubRejectResponse(_) => "SkillsHubRejectResponse",
            tentaflow_protocol::SkillsPayload::CuratorRunRequest(_) => "SkillsCuratorRunRequest",
            tentaflow_protocol::SkillsPayload::CuratorRunResponse(_) => "SkillsCuratorRunResponse",
            tentaflow_protocol::SkillsPayload::CuratorApplyRequest(_) => {
                "SkillsCuratorApplyRequest"
            }
            tentaflow_protocol::SkillsPayload::CuratorApplyResponse(_) => {
                "SkillsCuratorApplyResponse"
            }
            tentaflow_protocol::SkillsPayload::CuratorRollbackRequest(_) => {
                "SkillsCuratorRollbackRequest"
            }
            tentaflow_protocol::SkillsPayload::CuratorRollbackResponse(_) => {
                "SkillsCuratorRollbackResponse"
            }
        },
        MessageBody::AgentsBody(p) => match p {
            tentaflow_protocol::AgentsPayload::ListRequest(_) => "AgentsListRequest",
            tentaflow_protocol::AgentsPayload::ListResponse(_) => "AgentsListResponse",
            tentaflow_protocol::AgentsPayload::DetailRequest(_) => "AgentsDetailRequest",
            tentaflow_protocol::AgentsPayload::DetailResponse(_) => "AgentsDetailResponse",
            tentaflow_protocol::AgentsPayload::UpsertRequest(_) => "AgentsUpsertRequest",
            tentaflow_protocol::AgentsPayload::UpsertResponse(_) => "AgentsUpsertResponse",
            tentaflow_protocol::AgentsPayload::DeleteRequest(_) => "AgentsDeleteRequest",
            tentaflow_protocol::AgentsPayload::DeleteResponse(_) => "AgentsDeleteResponse",
            tentaflow_protocol::AgentsPayload::RunsListRequest(_) => "AgentRunsListRequest",
            tentaflow_protocol::AgentsPayload::RunsListResponse(_) => "AgentRunsListResponse",
            tentaflow_protocol::AgentsPayload::RunDetailRequest(_) => "AgentRunDetailRequest",
            tentaflow_protocol::AgentsPayload::RunDetailResponse(_) => "AgentRunDetailResponse",
            tentaflow_protocol::AgentsPayload::ToolsCatalogRequest(_) => "ToolsCatalogRequest",
            tentaflow_protocol::AgentsPayload::ToolsCatalogResponse(_) => "ToolsCatalogResponse",
            tentaflow_protocol::AgentsPayload::RunReplyRequest(_) => "AgentRunReplyRequest",
            tentaflow_protocol::AgentsPayload::RunReplyResponse(_) => "AgentRunReplyResponse",
            tentaflow_protocol::AgentsPayload::PermissionReplyRequest(_) => {
                "AgentPermissionReplyRequest"
            }
            tentaflow_protocol::AgentsPayload::PermissionReplyResponse(_) => {
                "AgentPermissionReplyResponse"
            }
            tentaflow_protocol::AgentsPayload::RunCancelRequest(_) => "AgentRunCancelRequest",
            tentaflow_protocol::AgentsPayload::RunCancelResponse(_) => "AgentRunCancelResponse",
            tentaflow_protocol::AgentsPayload::RunEventsSubscribeRequest(_) => {
                "AgentRunEventsSubscribeRequest"
            }
            tentaflow_protocol::AgentsPayload::RunEvent(_) => "AgentRunEvent",
            tentaflow_protocol::AgentsPayload::RunStartRequest(_) => "AgentRunStartRequest",
            tentaflow_protocol::AgentsPayload::RunStartResponse(_) => "AgentRunStartResponse",
            tentaflow_protocol::AgentsPayload::BuilderAssistRequest(_) => {
                "AgentBuilderAssistRequest"
            }
            tentaflow_protocol::AgentsPayload::BuilderAssistResponse(_) => {
                "AgentBuilderAssistResponse"
            }
        },
        MessageBody::SyncConflictBody(p) => match p {
            tentaflow_protocol::SyncConflictPayload::ListRequest(_) => "SyncConflictsListRequest",
            tentaflow_protocol::SyncConflictPayload::ListResponse(_) => "SyncConflictsListResponse",
            tentaflow_protocol::SyncConflictPayload::ResolveRequest(_) => {
                "SyncConflictResolveRequest"
            }
            tentaflow_protocol::SyncConflictPayload::ResolveResponse(_) => {
                "SyncConflictResolveResponse"
            }
        },
        MessageBody::SyncStorageBody(p) => match p {
            tentaflow_protocol::SyncStoragePayload::ReportRequest(_) => "SyncStorageReportRequest",
            tentaflow_protocol::SyncStoragePayload::ReportResponse(_) => {
                "SyncStorageReportResponse"
            }
        },
        MessageBody::FlowListRequest => "FlowListRequest",
        MessageBody::FlowListResponse { .. } => "FlowListResponse",
        MessageBody::FlowDetailRequest { .. } => "FlowDetailRequest",
        MessageBody::FlowDetailResponse(_) => "FlowDetailResponse",
        MessageBody::FlowCreateRequestBody(_) => "FlowCreateRequest",
        MessageBody::FlowCreateResponse { .. } => "FlowCreateResponse",
        MessageBody::FlowDeleteRequest { .. } => "FlowDeleteRequest",
        MessageBody::FlowDeleteResponse { .. } => "FlowDeleteResponse",
        MessageBody::FlowExecutionsListRequest { .. } => "FlowExecutionsListRequest",
        MessageBody::FlowExecutionsListResponse { .. } => "FlowExecutionsListResponse",
        MessageBody::PromptListRequest => "PromptListRequest",
        MessageBody::PromptListResponse { .. } => "PromptListResponse",
        MessageBody::PromptDetailRequest { .. } => "PromptDetailRequest",
        MessageBody::PromptDetailResponse(_) => "PromptDetailResponse",
        MessageBody::DeploymentBody(p) => match p {
            tentaflow_protocol::DeploymentPayload::ReqStart(_) => "ServiceManifestDeployRequest",
            tentaflow_protocol::DeploymentPayload::ResStart(_) => "ServiceManifestDeployResponse",
            tentaflow_protocol::DeploymentPayload::ReqStatus(_) => "DeploymentStatusRequest",
            tentaflow_protocol::DeploymentPayload::ResStatus(_) => "DeploymentStatusResponse",
            tentaflow_protocol::DeploymentPayload::ReqList(_) => "DeploymentListRequest",
            tentaflow_protocol::DeploymentPayload::ResList(_) => "DeploymentListResponse",
            tentaflow_protocol::DeploymentPayload::ReqLogStream(_) => "DeploymentLogStreamRequest",
            tentaflow_protocol::DeploymentPayload::StreamChunk(_) => "DeploymentStreamChunk",
            tentaflow_protocol::DeploymentPayload::StreamEnd(_) => "DeploymentStreamEnd",
            tentaflow_protocol::DeploymentPayload::ReqRedeploy(_) => "ServiceRedeployRequest",
            tentaflow_protocol::DeploymentPayload::ResRedeploy(_) => "ServiceRedeployResponse",
        },
        MessageBody::ServiceBody(p) => match p {
            tentaflow_protocol::ServicePayload::ReqList(_) => "ServiceListRequest",
            tentaflow_protocol::ServicePayload::ResList(_) => "ServiceListResponse",
            tentaflow_protocol::ServicePayload::ReqDelete(_) => "ServiceDeleteRequest",
            tentaflow_protocol::ServicePayload::ResDelete(_) => "ServiceDeleteResponse",
            tentaflow_protocol::ServicePayload::ReqPin(_) => "ServicePinRequest",
            tentaflow_protocol::ServicePayload::ResPin(_) => "ServicePinResponse",
            tentaflow_protocol::ServicePayload::ReqPause(_) => "ServicePauseRequest",
            tentaflow_protocol::ServicePayload::ResPause(_) => "ServicePauseResponse",
            tentaflow_protocol::ServicePayload::ReqStart(_) => "ServiceStartRequest",
            tentaflow_protocol::ServicePayload::ResStart(_) => "ServiceStartResponse",
            tentaflow_protocol::ServicePayload::ReqUpdate(_) => "ServiceConfigUpdateRequest",
            tentaflow_protocol::ServicePayload::ResUpdate(_) => "ServiceConfigUpdateResponse",
            tentaflow_protocol::ServicePayload::ReqVramHint(_) => "ServiceVramHintRequest",
            tentaflow_protocol::ServicePayload::ResVramHint(_) => "ServiceVramHintResponse",
            tentaflow_protocol::ServicePayload::ReqEnginePresets(_) => {
                "ServiceEnginePresetsRequest"
            }
            tentaflow_protocol::ServicePayload::ResEnginePresets(_) => {
                "ServiceEnginePresetsResponse"
            }
            tentaflow_protocol::ServicePayload::ReqModelCatalog(_) => "ServiceModelCatalogRequest",
            tentaflow_protocol::ServicePayload::ResModelCatalog(_) => "ServiceModelCatalogResponse",
            tentaflow_protocol::ServicePayload::ReqModelSelection(_) => {
                "ServiceModelSelectionRequest"
            }
            tentaflow_protocol::ServicePayload::ResModelSelection(_) => {
                "ServiceModelSelectionResponse"
            }
            tentaflow_protocol::ServicePayload::ReqOauthStart(_) => "ServiceOauthStartRequest",
            tentaflow_protocol::ServicePayload::ResOauthStart(_) => "ServiceOauthStartResponse",
            tentaflow_protocol::ServicePayload::ReqOauthPoll(_) => "ServiceOauthPollRequest",
            tentaflow_protocol::ServicePayload::ResOauthPoll(_) => "ServiceOauthPollResponse",
        },
        MessageBody::SystemEventBody(p) => match p {
            tentaflow_protocol::SystemEventPayload::ServiceStatusChanged { .. } => {
                "ServiceStatusChanged"
            }
            tentaflow_protocol::SystemEventPayload::MeshPeerStatusChanged { .. } => {
                "MeshPeerStatusChanged"
            }
            tentaflow_protocol::SystemEventPayload::UserNotification { .. } => "UserNotification",
        },
        MessageBody::MeetingLiveEventBody(_) => "MeetingLiveEvent",
        MessageBody::MeetingBody(p) => match p {
            tentaflow_protocol::MeetingPayload::ReqSessionStart(_) => "MeetingSessionStartRequest",
            tentaflow_protocol::MeetingPayload::ResSessionStart(_) => "MeetingSessionStartResponse",
            tentaflow_protocol::MeetingPayload::ReqSessionLeave(_) => "MeetingSessionLeaveRequest",
            tentaflow_protocol::MeetingPayload::ResSessionLeave(_) => "MeetingSessionLeaveResponse",
            tentaflow_protocol::MeetingPayload::ReqSessionList(_) => "MeetingSessionListRequest",
            tentaflow_protocol::MeetingPayload::ResSessionList(_) => "MeetingSessionListResponse",
            tentaflow_protocol::MeetingPayload::ReqSessionDetail(_) => {
                "MeetingSessionDetailRequest"
            }
            tentaflow_protocol::MeetingPayload::ResSessionDetail(_) => {
                "MeetingSessionDetailResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqTranscriptsList(_) => {
                "MeetingTranscriptsListRequest"
            }
            tentaflow_protocol::MeetingPayload::ResTranscriptsList(_) => {
                "MeetingTranscriptsListResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqActiveSession(_) => {
                "MeetingActiveSessionRequest"
            }
            tentaflow_protocol::MeetingPayload::ResActiveSession(_) => {
                "MeetingActiveSessionResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqSettingsGet(_) => "MeetingSettingsGetRequest",
            tentaflow_protocol::MeetingPayload::ResSettingsGet(_) => "MeetingSettingsGetResponse",
            tentaflow_protocol::MeetingPayload::ReqSettingsUpdate(_) => {
                "MeetingSettingsUpdateRequest"
            }
            tentaflow_protocol::MeetingPayload::ResSettingsUpdate(_) => {
                "MeetingSettingsUpdateResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqSummariesList(_) => {
                "MeetingSummariesListRequest"
            }
            tentaflow_protocol::MeetingPayload::ResSummariesList(_) => {
                "MeetingSummariesListResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqActionItemsList(_) => {
                "MeetingActionItemsListRequest"
            }
            tentaflow_protocol::MeetingPayload::ResActionItemsList(_) => {
                "MeetingActionItemsListResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqActionItemStatusUpdate(_) => {
                "MeetingActionItemStatusUpdateRequest"
            }
            tentaflow_protocol::MeetingPayload::ResActionItemStatusUpdate(_) => {
                "MeetingActionItemStatusUpdateResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqTranscriptExport(_) => {
                "MeetingTranscriptExportRequest"
            }
            tentaflow_protocol::MeetingPayload::ResTranscriptExport(_) => {
                "MeetingTranscriptExportResponse"
            }
            tentaflow_protocol::MeetingPayload::ReqWakeWord(_) => "MeetingWakeWordRequest",
            tentaflow_protocol::MeetingPayload::ResWakeWord(_) => "MeetingWakeWordResponse",
        },
        MessageBody::VncTunnelBody(p) => match p {
            tentaflow_protocol::VncTunnelPayload::ReqOpen(_) => "VncTunnelOpenRequest",
            tentaflow_protocol::VncTunnelPayload::ResOpen(_) => "VncTunnelOpenResponse",
            tentaflow_protocol::VncTunnelPayload::Chunk(_) => "VncTunnelChunk",
            tentaflow_protocol::VncTunnelPayload::ReqSend(_) => "VncTunnelSendRequest",
            tentaflow_protocol::VncTunnelPayload::ResSend(_) => "VncTunnelSendResponse",
            tentaflow_protocol::VncTunnelPayload::ReqClose(_) => "VncTunnelCloseRequest",
            tentaflow_protocol::VncTunnelPayload::ResClose(_) => "VncTunnelCloseResponse",
            tentaflow_protocol::VncTunnelPayload::StreamEnd(_) => "VncTunnelStreamEnd",
        },
        MessageBody::BrowserCaptureBody(payload) => match payload {
            tentaflow_protocol::BrowserCapturePayload::Request(_) => "BrowserCaptureRequest",
            tentaflow_protocol::BrowserCapturePayload::Response(_) => "BrowserCaptureResponse",
        },
        MessageBody::RegistryListRequest => "RegistryListRequest",
        MessageBody::RegistryListResponse { .. } => "RegistryListResponse",
        MessageBody::AuditEventBody(_) => "AuditEvent",
        MessageBody::ContainerBody(p) => match p {
            tentaflow_protocol::ContainerPayload::ListRequest => "ContainerListRequest",
            tentaflow_protocol::ContainerPayload::ListResponse { .. } => "ContainerListResponse",
            tentaflow_protocol::ContainerPayload::StartRequest { .. } => "ContainerStartRequest",
            tentaflow_protocol::ContainerPayload::StartResponse { .. } => "ContainerStartResponse",
            tentaflow_protocol::ContainerPayload::StopRequest { .. } => "ContainerStopRequest",
            tentaflow_protocol::ContainerPayload::StopResponse { .. } => "ContainerStopResponse",
            tentaflow_protocol::ContainerPayload::LogStreamRequest { .. } => {
                "ContainerLogStreamRequest"
            }
            tentaflow_protocol::ContainerPayload::LogChunkBody(_) => "ContainerLogChunk",
        },
        MessageBody::VoiceProfileListRequest => "VoiceProfileListRequest",
        MessageBody::VoiceProfileListResponse { .. } => "VoiceProfileListResponse",
        MessageBody::TtsRuleListRequest => "TtsRuleListRequest",
        MessageBody::TtsRuleListResponse { .. } => "TtsRuleListResponse",
        MessageBody::TtsRuleCreateRequest(_) => "TtsRuleCreateRequest",
        MessageBody::TtsRuleCreateResponse { .. } => "TtsRuleCreateResponse",
        MessageBody::TtsRuleDeleteRequest { .. } => "TtsRuleDeleteRequest",
        MessageBody::TtsRuleDeleteResponse { .. } => "TtsRuleDeleteResponse",
        MessageBody::TtsPreviewRequest { .. } => "TtsPreviewRequest",
        MessageBody::TtsPreviewResponse { .. } => "TtsPreviewResponse",
        MessageBody::PiiRuleBody(p) => match p {
            tentaflow_protocol::PiiRulePayload::ListRequest => "PiiRuleListRequest",
            tentaflow_protocol::PiiRulePayload::ListResponse { .. } => "PiiRuleListResponse",
        },
        MessageBody::VisionBody(p) => match p {
            tentaflow_protocol::VisionInferPayload::InferRequest(_) => "VisionInferRequest",
            tentaflow_protocol::VisionInferPayload::InferResponse(_) => "VisionInferResponse",
        },
        MessageBody::RerankBody(p) => match p {
            tentaflow_protocol::RerankExchange::Request(_) => "RerankRequest",
            tentaflow_protocol::RerankExchange::Response(_) => "RerankResponse",
        },
        MessageBody::FastPathListRequest => "FastPathListRequest",
        MessageBody::FastPathListResponse { .. } => "FastPathListResponse",
        MessageBody::SettingsListRequest => "SettingsListRequest",
        MessageBody::SettingsListResponse { .. } => "SettingsListResponse",
        MessageBody::SettingsUpdateRequestBody(_) => "SettingsUpdateRequest",
        MessageBody::SettingsUpdateResponse { .. } => "SettingsUpdateResponse",
        MessageBody::NetworkBody(p) => match p {
            tentaflow_protocol::NetworkPayload::ReqInterfacesList => "NetworkInterfacesListRequest",
            tentaflow_protocol::NetworkPayload::ResInterfacesList { .. } => {
                "NetworkInterfacesListResponse"
            }
            tentaflow_protocol::NetworkPayload::ReqConfigGet => "NetworkConfigGetRequest",
            tentaflow_protocol::NetworkPayload::ResConfigGet(_) => "NetworkConfigGetResponse",
            tentaflow_protocol::NetworkPayload::ReqConfigUpdate(_) => "NetworkConfigUpdateRequest",
            tentaflow_protocol::NetworkPayload::ResConfigUpdate { .. } => {
                "NetworkConfigUpdateResponse"
            }
            tentaflow_protocol::NetworkPayload::ReqRelayStatus => "NetworkRelayStatusRequest",
            tentaflow_protocol::NetworkPayload::ResRelayStatus(_) => "NetworkRelayStatusResponse",
        },
        MessageBody::DashboardMetricsRequest => "DashboardMetricsRequest",
        MessageBody::DashboardMetricsResponse(_) => "DashboardMetricsResponse",
        MessageBody::MeshNodeListRequest => "MeshNodeListRequest",
        MessageBody::MeshNodeListResponseBody(_) => "MeshNodeListResponse",
        MessageBody::MeshNodeDetailRequestBody(_) => "MeshNodeDetailRequest",
        MessageBody::MeshNodeDetailResponseBody(_) => "MeshNodeDetailResponse",
        MessageBody::MeshPendingListRequest => "MeshPendingListRequest",
        MessageBody::MeshPendingListResponseBody(_) => "MeshPendingListResponse",
        MessageBody::MeshIdentityRequest => "MeshIdentityRequest",
        MessageBody::MeshIdentityResponseBody(_) => "MeshIdentityResponse",
        MessageBody::MeshServicesListRequest => "MeshServicesListRequest",
        MessageBody::MeshServicesListResponseBody(_) => "MeshServicesListResponse",
        MessageBody::MeshTrustedListRequest => "MeshTrustedListRequest",
        MessageBody::MeshTrustedListResponseBody(_) => "MeshTrustedListResponse",
        MessageBody::MeshPairingStartRequestBody(_) => "MeshPairingStartRequest",
        MessageBody::MeshPairingStartResponseBody(_) => "MeshPairingStartResponse",
        MessageBody::MeshPairingConfirmRequestBody(_) => "MeshPairingConfirmRequest",
        MessageBody::MeshPairingConfirmResponseBody(_) => "MeshPairingConfirmResponse",
        MessageBody::MeshPairingRejectRequestBody(_) => "MeshPairingRejectRequest",
        MessageBody::MeshPairingRejectResponseBody(_) => "MeshPairingRejectResponse",
        MessageBody::MeshTrustRevokeRequestBody(_) => "MeshTrustRevokeRequest",
        MessageBody::MeshTrustRevokeResponseBody(_) => "MeshTrustRevokeResponse",
        MessageBody::MeshTrustRetrustRequestBody(_) => "MeshTrustRetrustRequest",
        MessageBody::MeshTrustRetrustResponseBody(_) => "MeshTrustRetrustResponse",
        MessageBody::MeshConnectRequestBody(_) => "MeshConnectRequest",
        MessageBody::MeshConnectResponseBody(_) => "MeshConnectResponse",
        MessageBody::MeshNodeCommandRequestBody(_) => "MeshNodeCommandRequest",
        MessageBody::MeshNodeCommandResponseBody(_) => "MeshNodeCommandResponse",
        MessageBody::MeshNodeNetworkConfigRequestBody(_) => "MeshNodeNetworkConfigRequest",
        MessageBody::MeshNodeNetworkConfigResponseBody(_) => "MeshNodeNetworkConfigResponse",
        MessageBody::MeshNodeProfileSetRequestBody(_) => "MeshNodeProfileSetRequest",
        MessageBody::MeshNodeProfileSetResponseBody(_) => "MeshNodeProfileSetResponse",
        MessageBody::BaselineDonorListRequest => "BaselineDonorListRequest",
        MessageBody::BaselineDonorListResponseBody(_) => "BaselineDonorListResponse",
        MessageBody::BaselineAdoptStartRequestBody(_) => "BaselineAdoptStartRequest",
        MessageBody::BaselineAdoptStartResponseBody(_) => "BaselineAdoptStartResponse",
        MessageBody::BaselineAdoptStatusRequest => "BaselineAdoptStatusRequest",
        MessageBody::BaselineAdoptStatusResponseBody(_) => "BaselineAdoptStatusResponse",
        MessageBody::BaselineAdoptClearRequest => "BaselineAdoptClearRequest",
        MessageBody::BaselineAdoptClearResponseBody(_) => "BaselineAdoptClearResponse",
        MessageBody::CatalogListRequestBody(_) => "CatalogListRequest",
        MessageBody::CatalogListResponseBody(_) => "CatalogListResponse",
        MessageBody::ModelAliasListRequest => "ModelAliasListRequest",
        MessageBody::ModelAliasListResponseBody(_) => "ModelAliasListResponse",
        MessageBody::ModelAliasCreateRequestBody(_) => "ModelAliasCreateRequest",
        MessageBody::ModelAliasCreateResponseBody(_) => "ModelAliasCreateResponse",
        MessageBody::ModelAliasUpdateRequestBody(_) => "ModelAliasUpdateRequest",
        MessageBody::ModelAliasUpdateResponseBody(_) => "ModelAliasUpdateResponse",
        MessageBody::ModelAliasDeleteRequestBody(_) => "ModelAliasDeleteRequest",
        MessageBody::ModelAliasDeleteResponseBody(_) => "ModelAliasDeleteResponse",
        MessageBody::FlowUpdateRequestBody(_) => "FlowUpdateRequest",
        MessageBody::FlowUpdateResponseBody(_) => "FlowUpdateResponse",
        MessageBody::FlowNodeTemplatesListRequest => "FlowNodeTemplatesListRequest",
        MessageBody::FlowNodeTemplatesListResponseBody(_) => "FlowNodeTemplatesListResponse",
        MessageBody::FlowVersionListRequestBody(_) => "FlowVersionListRequest",
        MessageBody::FlowVersionListResponseBody(_) => "FlowVersionListResponse",
        MessageBody::FlowVersionGetRequestBody(_) => "FlowVersionGetRequest",
        MessageBody::FlowVersionGetResponseBody(_) => "FlowVersionGetResponse",
        MessageBody::FlowVersionRestoreRequestBody(_) => "FlowVersionRestoreRequest",
        MessageBody::FlowVersionRestoreResponseBody(_) => "FlowVersionRestoreResponse",
        MessageBody::FlowFactoryRestoreRequestBody(_) => "FlowFactoryRestoreRequest",
        MessageBody::SsoProvidersListRequest => "SsoProvidersListRequest",
        MessageBody::SsoProvidersListResponseBody(_) => "SsoProvidersListResponse",
        MessageBody::SsoProviderCreateRequestBody(_) => "SsoProviderCreateRequest",
        MessageBody::SsoProviderCreateResponseBody(_) => "SsoProviderCreateResponse",
        MessageBody::SsoProviderDeleteRequestBody(_) => "SsoProviderDeleteRequest",
        MessageBody::SsoProviderDeleteResponseBody(_) => "SsoProviderDeleteResponse",
        MessageBody::TlsStatusRequest => "TlsStatusRequest",
        MessageBody::TlsStatusResponseBody(_) => "TlsStatusResponse",
        MessageBody::NgcStatusRequest => "NgcStatusRequest",
        MessageBody::NgcStatusResponseBody(_) => "NgcStatusResponse",
        MessageBody::NimCatalogListRequest => "NimCatalogListRequest",
        MessageBody::NimCatalogListResponseBody(_) => "NimCatalogListResponse",
        MessageBody::DeployVllmRecommendRequestBody(_) => "DeployVllmRecommendRequest",
        MessageBody::DeployVllmRecommendResponseBody(_) => "DeployVllmRecommendResponse",
        MessageBody::AliasConsumerListRequestBody(_) => "AliasConsumerListRequest",
        MessageBody::AliasConsumerListResponseBody(_) => "AliasConsumerListResponse",
        MessageBody::AliasConsumerGrantRequestBody(_) => "AliasConsumerGrantRequest",
        MessageBody::AliasConsumerRevokeRequestBody(_) => "AliasConsumerRevokeRequest",
        MessageBody::AliasVisibilitySetRequestBody(_) => "AliasVisibilitySetRequest",
        MessageBody::ModelVisibilityListRequest => "ModelVisibilityListRequest",
        MessageBody::ModelVisibilityListResponseBody(_) => "ModelVisibilityListResponse",
        MessageBody::ModelVisibilitySetRequestBody(_) => "ModelVisibilitySetRequest",
        MessageBody::ModelConsumerListRequestBody(_) => "ModelConsumerListRequest",
        MessageBody::ModelConsumerListResponseBody(_) => "ModelConsumerListResponse",
        MessageBody::ModelConsumerGrantRequestBody(_) => "ModelConsumerGrantRequest",
        MessageBody::ModelConsumerRevokeRequestBody(_) => "ModelConsumerRevokeRequest",
        MessageBody::AddonAccessListRequestBody(_) => "AddonAccessListRequest",
        MessageBody::AddonAccessListResponseBody(_) => "AddonAccessListResponse",
        MessageBody::AddonAccessDecisionRequestBody(_) => "AddonAccessDecisionRequest",
        MessageBody::AccessMutationResponseBody(_) => "AccessMutationResponse",
        MessageBody::SuggestServicePortRequestBody(_) => "SuggestServicePortRequest",
        MessageBody::SuggestServicePortResponseBody(_) => "SuggestServicePortResponse",
        MessageBody::EngineRecommendRequestBody(_) => "EngineRecommendRequest",
        MessageBody::EngineRecommendResponseBody(_) => "EngineRecommendResponse",
        // ServiceManifestDeploy przeniesione do DeploymentPayload::ReqStart/ResStart.
        MessageBody::AddonsListRequest => "AddonsListRequest",
        MessageBody::AddonsListResponseBody(_) => "AddonsListResponse",
        MessageBody::AddonUiBody(p) => match p {
            tentaflow_protocol::AddonUiPayload::ReqApplicationsList => {
                "AddonApplicationsListRequest"
            }
            tentaflow_protocol::AddonUiPayload::ResApplicationsList { .. } => {
                "AddonApplicationsListResponse"
            }
            tentaflow_protocol::AddonUiPayload::ReqAppsList => "AppsListRequest",
            tentaflow_protocol::AddonUiPayload::ResAppsList { .. } => "AppsListResponse",
        },
        MessageBody::AddonInstanceBody(p) => match p {
            tentaflow_protocol::AddonInstancePayload::ReqCatalogList => "AddonCatalogListRequest",
            tentaflow_protocol::AddonInstancePayload::ResCatalogList { .. } => {
                "AddonCatalogListResponse"
            }
            tentaflow_protocol::AddonInstancePayload::ReqInstall(_) => {
                "AddonInstanceInstallRequest"
            }
            tentaflow_protocol::AddonInstancePayload::ResInstall(_) => {
                "AddonInstanceInstallResponse"
            }
            tentaflow_protocol::AddonInstancePayload::ReqDuplicate(_) => {
                "AddonInstanceDuplicateRequest"
            }
            tentaflow_protocol::AddonInstancePayload::ReqVersions(_) => {
                "AddonInstanceVersionsRequest"
            }
            tentaflow_protocol::AddonInstancePayload::ResVersions(_) => {
                "AddonInstanceVersionsResponse"
            }
            tentaflow_protocol::AddonInstancePayload::ReqUpdate(_) => "AddonInstanceUpdateRequest",
            tentaflow_protocol::AddonInstancePayload::ResUpdate(_) => "AddonInstanceUpdateResponse",
            tentaflow_protocol::AddonInstancePayload::ReqInstallStep(_) => {
                "AddonInstanceInstallStepRequest"
            }
            tentaflow_protocol::AddonInstancePayload::ResInstallStep(_) => {
                "AddonInstanceInstallStepResponse"
            }
        },
        MessageBody::AddonStorageBody(p) => match p {
            tentaflow_protocol::AddonStoragePayload::StatsRequest(_) => "AddonStorageStatsRequest",
            tentaflow_protocol::AddonStoragePayload::StatsResponse(_) => {
                "AddonStorageStatsResponse"
            }
        },
        MessageBody::AddonVectorBody(p) => match p {
            tentaflow_protocol::AddonVectorPayload::GetConfigRequest(_) => {
                "AddonVectorGetConfigRequest"
            }
            tentaflow_protocol::AddonVectorPayload::GetConfigResponse(_) => {
                "AddonVectorGetConfigResponse"
            }
            tentaflow_protocol::AddonVectorPayload::SetConfigRequest(_) => {
                "AddonVectorSetConfigRequest"
            }
            tentaflow_protocol::AddonVectorPayload::SetConfigResponse(_) => {
                "AddonVectorSetConfigResponse"
            }
        },
        MessageBody::IamBody(p) => match p {
            tentaflow_protocol::IamPayload::ReqListUsers => "IamListUsersRequest",
            tentaflow_protocol::IamPayload::ResListUsers { .. } => "IamListUsersResponse",
            tentaflow_protocol::IamPayload::ReqGetUser { .. } => "IamGetUserRequest",
            tentaflow_protocol::IamPayload::ResGetUser { .. } => "IamGetUserResponse",
            tentaflow_protocol::IamPayload::ReqCreateUser { .. } => "IamCreateUserRequest",
            tentaflow_protocol::IamPayload::ResCreateUser { .. } => "IamCreateUserResponse",
            tentaflow_protocol::IamPayload::ReqUpdateUser { .. } => "IamUpdateUserRequest",
            tentaflow_protocol::IamPayload::ReqDeleteUser { .. } => "IamDeleteUserRequest",
            tentaflow_protocol::IamPayload::ReqSetUserGroups { .. } => "IamSetUserGroupsRequest",
            tentaflow_protocol::IamPayload::ReqResetUserPassword { .. } => {
                "IamResetUserPasswordRequest"
            }
            tentaflow_protocol::IamPayload::ReqListGroups => "IamListGroupsRequest",
            tentaflow_protocol::IamPayload::ResListGroups { .. } => "IamListGroupsResponse",
            tentaflow_protocol::IamPayload::ReqCreateGroup { .. } => "IamCreateGroupRequest",
            tentaflow_protocol::IamPayload::ResCreateGroup { .. } => "IamCreateGroupResponse",
            tentaflow_protocol::IamPayload::ReqUpdateGroup { .. } => "IamUpdateGroupRequest",
            tentaflow_protocol::IamPayload::ReqDeleteGroup { .. } => "IamDeleteGroupRequest",
            tentaflow_protocol::IamPayload::ReqGroupMembers { .. } => "IamGroupMembersRequest",
            tentaflow_protocol::IamPayload::ResGroupMembers { .. } => "IamGroupMembersResponse",
            tentaflow_protocol::IamPayload::ReqSetPermission { .. } => "IamSetPermissionRequest",
            tentaflow_protocol::IamPayload::ReqClearPermission { .. } => {
                "IamClearPermissionRequest"
            }
            tentaflow_protocol::IamPayload::ReqListPermsForResource { .. } => {
                "IamListPermsForResourceRequest"
            }
            tentaflow_protocol::IamPayload::ReqListPermsForSubject { .. } => {
                "IamListPermsForSubjectRequest"
            }
            tentaflow_protocol::IamPayload::ResListPermissions { .. } => {
                "IamListPermissionsResponse"
            }
            tentaflow_protocol::IamPayload::ResOk => "IamOkResponse",
            tentaflow_protocol::IamPayload::ReqListOrganizations => "IamListOrganizationsRequest",
            tentaflow_protocol::IamPayload::ResListOrganizations { .. } => {
                "IamListOrganizationsResponse"
            }
        },
        MessageBody::AuditLogListRequestBody(_) => "AuditLogListRequest",
        MessageBody::AuditLogListResponseBody(_) => "AuditLogListResponse",
        MessageBody::AuditLogExportRequestBody(_) => "AuditLogExportRequest",
        MessageBody::AuditLogExportResponseBody(_) => "AuditLogExportResponse",
        MessageBody::AuditLogCleanupRequestBody(_) => "AuditLogCleanupRequest",
        MessageBody::AuditLogCleanupResponseBody(_) => "AuditLogCleanupResponse",
        MessageBody::AddonDetailRequestBody(_) => "AddonDetailRequest",
        MessageBody::AddonDetailResponseBody(_) => "AddonDetailResponse",
        MessageBody::AddonVisibilityListRequestBody(_) => "AddonVisibilityListRequest",
        MessageBody::AddonVisibilityListResponseBody(_) => "AddonVisibilityListResponse",
        MessageBody::AddonVisibilitySetRequestBody(_) => "AddonVisibilitySetRequest",
        MessageBody::AddonVisibilitySetResponseBody(_) => "AddonVisibilitySetResponse",
        MessageBody::AddonAdminOnlySetRequestBody(_) => "AddonAdminOnlySetRequest",
        MessageBody::AddonAdminOnlySetResponseBody(_) => "AddonAdminOnlySetResponse",
        MessageBody::AddonShowInCatalogSetRequestBody(_) => "AddonShowInCatalogSetRequest",
        MessageBody::AddonShowInCatalogSetResponseBody(_) => "AddonShowInCatalogSetResponse",
        MessageBody::AddonPermissionCatalogRequestBody(_) => "AddonPermissionCatalogRequest",
        MessageBody::AddonPermissionCatalogResponseBody(_) => "AddonPermissionCatalogResponse",
        MessageBody::AddonPermissionMatrixRequestBody(_) => "AddonPermissionMatrixRequest",
        MessageBody::AddonPermissionMatrixResponseBody(_) => "AddonPermissionMatrixResponse",
        MessageBody::AddonPermissionSetRequestBody(_) => "AddonPermissionSetRequest",
        MessageBody::AddonPermissionSetResponseBody(_) => "AddonPermissionSetResponse",
        MessageBody::AddonPermissionDefaultSetRequestBody(_) => "AddonPermissionDefaultSetRequest",
        MessageBody::AddonPermissionDefaultSetResponseBody(_) => {
            "AddonPermissionDefaultSetResponse"
        }
        MessageBody::AddonPermissionCheckRequestBody(_) => "AddonPermissionCheckRequest",
        MessageBody::AddonPermissionCheckResponseBody(_) => "AddonPermissionCheckResponse",
        MessageBody::AddonOAuthConfigListRequestBody(_) => "AddonOAuthConfigListRequest",
        MessageBody::AddonOAuthConfigListResponseBody(_) => "AddonOAuthConfigListResponse",
        MessageBody::AddonOAuthConfigSetRequestBody(_) => "AddonOAuthConfigSetRequest",
        MessageBody::AddonOAuthConfigSetResponseBody(_) => "AddonOAuthConfigSetResponse",
        MessageBody::AddonOAuthConfigClearSecretRequestBody(_) => {
            "AddonOAuthConfigClearSecretRequest"
        }
        MessageBody::AddonOAuthConfigClearSecretResponseBody(_) => {
            "AddonOAuthConfigClearSecretResponse"
        }
        MessageBody::AddonOAuthAuthorizeStartRequestBody(_) => "AddonOAuthAuthorizeStartRequest",
        MessageBody::AddonOAuthAuthorizeStartResponseBody(_) => "AddonOAuthAuthorizeStartResponse",
        MessageBody::AddonOAuthLinkedAccountsRequestBody(_) => "AddonOAuthLinkedAccountsRequest",
        MessageBody::AddonOAuthLinkedAccountsResponseBody(_) => "AddonOAuthLinkedAccountsResponse",
        MessageBody::AddonOAuthRevokeRequestBody(_) => "AddonOAuthRevokeRequest",
        MessageBody::AddonOAuthRevokeResponseBody(_) => "AddonOAuthRevokeResponse",
        MessageBody::AddonOAuthReauthorizeRequestBody(_) => "AddonOAuthReauthorizeRequest",
        MessageBody::AddonOAuthReauthorizeResponseBody(_) => "AddonOAuthReauthorizeResponse",
        MessageBody::AddonOAuthTestConnectionRequestBody(_) => "AddonOAuthTestConnectionRequest",
        MessageBody::AddonOAuthTestConnectionResponseBody(_) => "AddonOAuthTestConnectionResponse",
        MessageBody::MyOAuthAccountsListRequestBody(_) => "MyOAuthAccountsListRequest",
        MessageBody::MyOAuthAccountsListResponseBody(_) => "MyOAuthAccountsListResponse",
        MessageBody::AddonPermissionChangedEventBody(_) => "AddonPermissionChangedEvent",
        MessageBody::AddonToggleRequestBody(_) => "AddonToggleRequest",
        MessageBody::AddonToggleResponseBody(_) => "AddonToggleResponse",
        MessageBody::AddonInstallRequestBody(_) => "AddonInstallRequest",
        MessageBody::AddonInstallResponseBody(_) => "AddonInstallResponse",
        MessageBody::AddonUninstallRequestBody(_) => "AddonUninstallRequest",
        MessageBody::AddonUninstallResponseBody(_) => "AddonUninstallResponse",
        MessageBody::AddonTeardownPlanRequestBody(_) => "AddonTeardownPlanRequest",
        MessageBody::AddonTeardownPlanResponseBody(_) => "AddonTeardownPlanResponse",
        MessageBody::AddonTeardownStatusRequestBody(_) => "AddonTeardownStatusRequest",
        MessageBody::AddonTeardownStatusResponseBody(_) => "AddonTeardownStatusResponse",
        MessageBody::AddonTeardownArmRequestBody(_) => "AddonTeardownArmRequest",
        MessageBody::AddonTeardownArmResponseBody(_) => "AddonTeardownArmResponse",
        MessageBody::AddonTeardownDisarmRequestBody(_) => "AddonTeardownDisarmRequest",
        MessageBody::AddonDisablePreviewRequestBody(_) => "AddonDisablePreviewRequest",
        MessageBody::AddonDisablePreviewResponseBody(_) => "AddonDisablePreviewResponse",
        MessageBody::AddonConfigGetRequestBody(_) => "AddonConfigGetRequest",
        MessageBody::AddonConfigGetResponseBody(_) => "AddonConfigGetResponse",
        MessageBody::AddonRequirementInstallRequestBody(_) => "AddonRequirementInstallRequest",
        MessageBody::AddonRequirementInstallResponseBody(_) => "AddonRequirementInstallResponse",
        MessageBody::AddonConfigSetRequestBody(_) => "AddonConfigSetRequest",
        MessageBody::AddonConfigSetResponseBody(_) => "AddonConfigSetResponse",
        MessageBody::AddonLogsRequestBody(_) => "AddonLogsRequest",
        MessageBody::AddonLogsResponseBody(_) => "AddonLogsResponse",
        MessageBody::AddonToolsRequestBody(_) => "AddonToolsRequest",
        MessageBody::AddonToolsResponseBody(_) => "AddonToolsResponse",
        MessageBody::AddonResourcesGetRequestBody(_) => "AddonResourcesGetRequest",
        MessageBody::AddonResourcesGetResponseBody(_) => "AddonResourcesGetResponse",
        MessageBody::AddonResourcesSetRequestBody(_) => "AddonResourcesSetRequest",
        MessageBody::AddonResourcesSetResponseBody(_) => "AddonResourcesSetResponse",
        MessageBody::AddonNetworkRulesGetRequestBody(_) => "AddonNetworkRulesGetRequest",
        MessageBody::AddonNetworkRulesGetResponseBody(_) => "AddonNetworkRulesGetResponse",
        MessageBody::AddonNetworkRulesSetRequestBody(_) => "AddonNetworkRulesSetRequest",
        MessageBody::AddonNetworkRulesSetResponseBody(_) => "AddonNetworkRulesSetResponse",
        MessageBody::AddonReloadRequestBody(_) => "AddonReloadRequest",
        MessageBody::AddonReloadResponseBody(_) => "AddonReloadResponse",
        MessageBody::UiChannelCbor(_) => "UiChannelCbor",
        MessageBody::RoleCatalogBody(p) => match p {
            tentaflow_protocol::RoleCatalogPayload::ListRequest(_) => "RoleCatalogListRequest",
            tentaflow_protocol::RoleCatalogPayload::ListResponse { .. } => {
                "RoleCatalogListResponse"
            }
            tentaflow_protocol::RoleCatalogPayload::GetRequest { .. } => "RoleCatalogGetRequest",
            tentaflow_protocol::RoleCatalogPayload::GetBySlugRequest { .. } => {
                "RoleCatalogGetBySlugRequest"
            }
            tentaflow_protocol::RoleCatalogPayload::GetResponse { .. } => "RoleCatalogGetResponse",
            tentaflow_protocol::RoleCatalogPayload::ListLocalesRequest => {
                "RoleCatalogListLocalesRequest"
            }
            tentaflow_protocol::RoleCatalogPayload::ListLocalesResponse { .. } => {
                "RoleCatalogListLocalesResponse"
            }
            tentaflow_protocol::RoleCatalogPayload::CreateRequest(_) => "RoleCatalogCreateRequest",
            tentaflow_protocol::RoleCatalogPayload::CreateResponse(_) => {
                "RoleCatalogCreateResponse"
            }
            tentaflow_protocol::RoleCatalogPayload::UpdateRequest(_) => "RoleCatalogUpdateRequest",
            tentaflow_protocol::RoleCatalogPayload::UpdateResponse(_) => {
                "RoleCatalogUpdateResponse"
            }
            tentaflow_protocol::RoleCatalogPayload::DeactivateRequest { .. } => {
                "RoleCatalogDeactivateRequest"
            }
            tentaflow_protocol::RoleCatalogPayload::DeactivateResponse { .. } => {
                "RoleCatalogDeactivateResponse"
            }
        },
        MessageBody::Error(_) => "Error",
        MessageBody::ServiceAccountListRequest => "ServiceAccountListRequest",
        MessageBody::ServiceAccountListResponse { .. } => "ServiceAccountListResponse",
        MessageBody::ServiceAccountUsageRequest { .. } => "ServiceAccountUsageRequest",
        MessageBody::ServiceAccountUsageResponse { .. } => "ServiceAccountUsageResponse",
        MessageBody::ApiKeyScopeListRequest { .. } => "ApiKeyScopeListRequest",
        MessageBody::ApiKeyScopeListResponse { .. } => "ApiKeyScopeListResponse",
        MessageBody::ApiKeyScopeSetRequest { .. } => "ApiKeyScopeSetRequest",
        MessageBody::ApiKeyScopeClearRequest { .. } => "ApiKeyScopeClearRequest",
        MessageBody::ApiKeyRotateRequest { .. } => "ApiKeyRotateRequest",
        MessageBody::ApiKeyRotateResponse { .. } => "ApiKeyRotateResponse",
        MessageBody::TokenUsageBody(p) => match p {
            tentaflow_protocol::TokenUsagePayload::UsageSummaryRequest { .. } => {
                "TokenUsageSummaryRequest"
            }
            tentaflow_protocol::TokenUsagePayload::UsageSummaryResponse { .. } => {
                "TokenUsageSummaryResponse"
            }
            tentaflow_protocol::TokenUsagePayload::ListQuotasRequest => "TokenListQuotasRequest",
            tentaflow_protocol::TokenUsagePayload::ListQuotasResponse { .. } => {
                "TokenListQuotasResponse"
            }
            tentaflow_protocol::TokenUsagePayload::UpsertQuotaRequest { .. } => {
                "TokenUpsertQuotaRequest"
            }
            tentaflow_protocol::TokenUsagePayload::UpsertQuotaResponse { .. } => {
                "TokenUpsertQuotaResponse"
            }
            tentaflow_protocol::TokenUsagePayload::DeleteQuotaRequest { .. } => {
                "TokenDeleteQuotaRequest"
            }
            tentaflow_protocol::TokenUsagePayload::DeleteQuotaResponse => {
                "TokenDeleteQuotaResponse"
            }
            tentaflow_protocol::TokenUsagePayload::CoordinatorStatusRequest => {
                "TokenCoordinatorStatusRequest"
            }
            tentaflow_protocol::TokenUsagePayload::CoordinatorStatusResponse { .. } => {
                "TokenCoordinatorStatusResponse"
            }
        },
        MessageBody::ModelMetricsBody(p) => match p {
            tentaflow_protocol::ModelMetricsPayload::SummaryRequest { .. } => {
                "ModelMetricsSummaryRequest"
            }
            tentaflow_protocol::ModelMetricsPayload::SummaryResponse { .. } => {
                "ModelMetricsSummaryResponse"
            }
            tentaflow_protocol::ModelMetricsPayload::NodeServiceRequest { .. } => {
                "ModelMetricsNodeServiceRequest"
            }
            tentaflow_protocol::ModelMetricsPayload::NodeServiceResponse { .. } => {
                "ModelMetricsNodeServiceResponse"
            }
            tentaflow_protocol::ModelMetricsPayload::PricingGet => "ModelMetricsPricingGet",
            tentaflow_protocol::ModelMetricsPayload::PricingList { .. } => {
                "ModelMetricsPricingList"
            }
            tentaflow_protocol::ModelMetricsPayload::PricingSet { .. } => "ModelMetricsPricingSet",
            tentaflow_protocol::ModelMetricsPayload::PricingSetResult { .. } => {
                "ModelMetricsPricingSetResult"
            }
        },
        MessageBody::BenchmarkBody(p) => match p {
            tentaflow_protocol::BenchmarkPayload::ListRequest => "BenchmarkListRequest",
            tentaflow_protocol::BenchmarkPayload::ListResponse { .. } => "BenchmarkListResponse",
            tentaflow_protocol::BenchmarkPayload::GetRequest { .. } => "BenchmarkGetRequest",
            tentaflow_protocol::BenchmarkPayload::GetResponse { .. } => "BenchmarkGetResponse",
            tentaflow_protocol::BenchmarkPayload::SaveRequest { .. } => "BenchmarkSaveRequest",
            tentaflow_protocol::BenchmarkPayload::SaveResponse { .. } => "BenchmarkSaveResponse",
            tentaflow_protocol::BenchmarkPayload::DeleteRequest { .. } => "BenchmarkDeleteRequest",
            tentaflow_protocol::BenchmarkPayload::DeleteResult { .. } => "BenchmarkDeleteResult",
            tentaflow_protocol::BenchmarkPayload::StartRunRequest { .. } => {
                "BenchmarkStartRunRequest"
            }
            tentaflow_protocol::BenchmarkPayload::StartRunResponse { .. } => {
                "BenchmarkStartRunResponse"
            }
            tentaflow_protocol::BenchmarkPayload::RunStatusRequest { .. } => {
                "BenchmarkRunStatusRequest"
            }
            tentaflow_protocol::BenchmarkPayload::RunStatusResponse { .. } => {
                "BenchmarkRunStatusResponse"
            }
            tentaflow_protocol::BenchmarkPayload::RunResultsRequest { .. } => {
                "BenchmarkRunResultsRequest"
            }
            tentaflow_protocol::BenchmarkPayload::RunResultsResponse { .. } => {
                "BenchmarkRunResultsResponse"
            }
            tentaflow_protocol::BenchmarkPayload::ListRunsRequest { .. } => {
                "BenchmarkListRunsRequest"
            }
            tentaflow_protocol::BenchmarkPayload::ListRunsResponse { .. } => {
                "BenchmarkListRunsResponse"
            }
            tentaflow_protocol::BenchmarkPayload::RecentRunsRequest => "BenchmarkRecentRunsRequest",
            tentaflow_protocol::BenchmarkPayload::RecentRunsResponse { .. } => {
                "BenchmarkRecentRunsResponse"
            }
            tentaflow_protocol::BenchmarkPayload::CancelRunRequest { .. } => {
                "BenchmarkCancelRunRequest"
            }
            tentaflow_protocol::BenchmarkPayload::CancelRunResult { .. } => {
                "BenchmarkCancelRunResult"
            }
            tentaflow_protocol::BenchmarkPayload::RunStreamRequest { .. } => {
                "BenchmarkRunStreamRequest"
            }
            tentaflow_protocol::BenchmarkPayload::RunStreamChunk { .. } => {
                "BenchmarkRunStreamChunk"
            }
            tentaflow_protocol::BenchmarkPayload::RunStreamEnd { .. } => "BenchmarkRunStreamEnd",
        },
        MessageBody::VisionImportBody(p) => match p {
            tentaflow_protocol::VisionImportPayload::FetchManifestRequest(_) => {
                "VisionImportFetchManifestRequest"
            }
            tentaflow_protocol::VisionImportPayload::FetchManifestResponse(_) => {
                "VisionImportFetchManifestResponse"
            }
            tentaflow_protocol::VisionImportPayload::ImportRequest(_) => "VisionImportModelRequest",
            tentaflow_protocol::VisionImportPayload::ImportResponse(_) => {
                "VisionImportModelResponse"
            }
        },
        MessageBody::EventsBody(p) => match p {
            tentaflow_protocol::EventsPayload::BrowseRequest(_) => "EventsBrowseRequest",
            tentaflow_protocol::EventsPayload::BrowseResponse(_) => "EventsBrowseResponse",
            tentaflow_protocol::EventsPayload::RunRequest(_) => "EventsRunRequest",
            tentaflow_protocol::EventsPayload::RunResponse(_) => "EventsRunResponse",
            tentaflow_protocol::EventsPayload::StepIoRequest(_) => "EventsStepIoRequest",
            tentaflow_protocol::EventsPayload::StepIoResponse(_) => "EventsStepIoResponse",
        },
        MessageBody::ModelConversionBody(p) => match p {
            tentaflow_protocol::ModelConversionPayload::StartRequest(_) => {
                "ModelConversionStartRequest"
            }
            tentaflow_protocol::ModelConversionPayload::StartResponse(_) => {
                "ModelConversionStartResponse"
            }
            tentaflow_protocol::ModelConversionPayload::StatusRequest(_) => {
                "ModelConversionStatusRequest"
            }
            tentaflow_protocol::ModelConversionPayload::StatusResponse(_) => {
                "ModelConversionStatusResponse"
            }
        },
        MessageBody::EnvironmentPromotionBody(p) => match p {
            tentaflow_protocol::EnvironmentPromotionPayload::GetKindRequest(_) => {
                "EnvironmentGetKindRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::GetKindResponse(_) => {
                "EnvironmentGetKindResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::SetKindRequest(_) => {
                "EnvironmentSetKindRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::SetKindResponse(_) => {
                "EnvironmentSetKindResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::SetStrictIsolationRequest(_) => {
                "EnvironmentSetStrictIsolationRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::SetStrictIsolationResponse(_) => {
                "EnvironmentSetStrictIsolationResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ExportBundleRequest(_) => {
                "EnvironmentExportBundleRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ExportBundleResponse(_) => {
                "EnvironmentExportBundleResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ImportFromFileRequest(_) => {
                "EnvironmentImportFromFileRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::PullDonorListRequest(_) => {
                "EnvironmentPullDonorListRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::PullDonorListResponse(_) => {
                "EnvironmentPullDonorListResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::PullStartRequest(_) => {
                "EnvironmentPullStartRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::PullStartResponse(_) => {
                "EnvironmentPullStartResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::PullStatusRequest(_) => {
                "EnvironmentPullStatusRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::PullStatusResponse(_) => {
                "EnvironmentPullStatusResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ImportPreviewDiffRequest(_) => {
                "EnvironmentImportPreviewDiffRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ImportPreviewDiffResponse(_) => {
                "EnvironmentImportPreviewDiffResponse"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ImportApplyRequest(_) => {
                "EnvironmentImportApplyRequest"
            }
            tentaflow_protocol::EnvironmentPromotionPayload::ImportApplyResponse(_) => {
                "EnvironmentImportApplyResponse"
            }
        },
        MessageBody::StorageAdminBody(p) => match p {
            tentaflow_protocol::StorageAdminPayload::OverviewRequest => "StorageOverviewRequest",
            tentaflow_protocol::StorageAdminPayload::OverviewResponse(_) => {
                "StorageOverviewResponse"
            }
            tentaflow_protocol::StorageAdminPayload::BrowseRequest(_) => "StorageBrowseRequest",
            tentaflow_protocol::StorageAdminPayload::BrowseResponse(_) => "StorageBrowseResponse",
            tentaflow_protocol::StorageAdminPayload::CreateDirRequest(_) => {
                "StorageCreateDirRequest"
            }
            tentaflow_protocol::StorageAdminPayload::CreateDirResponse(_) => {
                "StorageCreateDirResponse"
            }
            tentaflow_protocol::StorageAdminPayload::MigrateRequest(_) => "StorageMigrateRequest",
            tentaflow_protocol::StorageAdminPayload::MigrateResponse(_) => "StorageMigrateResponse",
        },
        MessageBody::ProjectStudioBody(p) => {
            use tentaflow_protocol::project_studio::ProjectStudioPayload as Ps;
            match p {
                Ps::ProjectTreeRequest { .. } => "ProjectStudioProjectTreeRequest",
                Ps::ProjectTreeResponse { .. } => "ProjectStudioProjectTreeResponse",
                Ps::ProjectMoveRequest { .. } => "ProjectStudioProjectMoveRequest",
                Ps::ProjectMoveResult { .. } => "ProjectStudioProjectMoveResult",
                Ps::ProjectInheritancePreviewRequest { .. } => "ProjectStudioProjectInheritancePreviewRequest",
                Ps::ProjectInheritancePreviewResponse { .. } => "ProjectStudioProjectInheritancePreviewResponse",
                Ps::ProjectInheritanceSaveRequest { .. } => "ProjectStudioProjectInheritanceSaveRequest",
                Ps::ProjectInheritanceSaveResult { .. } => "ProjectStudioProjectInheritanceSaveResult",
                Ps::ProjectLifecyclePreviewRequest { .. } => "ProjectStudioProjectLifecyclePreviewRequest",
                Ps::ProjectLifecyclePreviewResponse { .. } => "ProjectStudioProjectLifecyclePreviewResponse",
                Ps::ProjectLifecycleRequest { .. } => "ProjectStudioProjectLifecycleRequest",
                Ps::ProjectLifecycleResult { .. } => "ProjectStudioProjectLifecycleResult",
                Ps::ProjectScopePreviewRequest { .. } => "ProjectStudioProjectScopePreviewRequest",
                Ps::ProjectScopePreviewResponse { .. } => "ProjectStudioProjectScopePreviewResponse",
                Ps::KnowledgeGraphRequest { .. } => "ProjectStudioKnowledgeGraphRequest",
                Ps::KnowledgeGraphResponse { .. } => "ProjectStudioKnowledgeGraphResponse",
                Ps::TentaGrafStatusRequest { .. } => "ProjectStudioTentaGrafStatusRequest",
                Ps::TentaGrafStatusResponse { .. } => "ProjectStudioTentaGrafStatusResponse",
                Ps::TentaGrafBuildRequest { .. } => "ProjectStudioTentaGrafBuildRequest",
                Ps::TentaGrafBuildResponse { .. } => "ProjectStudioTentaGrafBuildResponse",
                Ps::TaskNotPursuedRequest { .. } => "ProjectStudioTaskNotPursuedRequest",
                Ps::TaskNotPursuedResult { .. } => "ProjectStudioTaskNotPursuedResult",
                Ps::TaskTransferPreviewRequest { .. } => "ProjectStudioTaskTransferPreviewRequest",
                Ps::TaskTransferPreviewResponse { .. } => "ProjectStudioTaskTransferPreviewResponse",
                Ps::TaskTransferRequest { .. } => "ProjectStudioTaskTransferRequest",
                Ps::TaskTransferResult { .. } => "ProjectStudioTaskTransferResult",
                Ps::TaskKeyResolveRequest { .. } => "ProjectStudioTaskKeyResolveRequest",
                Ps::TaskKeyResolveResponse { .. } => "ProjectStudioTaskKeyResolveResponse",
                Ps::TaskIndexStatusRequest { .. } => "ProjectStudioTaskIndexStatusRequest",
                Ps::TaskIndexStatusResponse { .. } => "ProjectStudioTaskIndexStatusResponse",
                Ps::ProjectsListRequest { .. } => "ProjectStudioProjectsListRequest",
                Ps::ProjectsListResponse { .. } => "ProjectStudioProjectsListResponse",
                Ps::ProjectCreateRequest { .. } => "ProjectStudioProjectCreateRequest",
                Ps::ProjectCreateResponse { .. } => "ProjectStudioProjectCreateResponse",
                Ps::ProjectGetRequest { .. } => "ProjectStudioProjectGetRequest",
                Ps::ProjectGetResponse { .. } => "ProjectStudioProjectGetResponse",
                Ps::ProjectUpdateRequest { .. } => "ProjectStudioProjectUpdateRequest",
                Ps::ProjectUpdateResult { .. } => "ProjectStudioProjectUpdateResult",
                Ps::ProjectArchiveRequest { .. } => "ProjectStudioProjectArchiveRequest",
                Ps::ProjectArchiveResult { .. } => "ProjectStudioProjectArchiveResult",
                Ps::ProjectDeleteRequest { .. } => "ProjectStudioProjectDeleteRequest",
                Ps::ProjectDeleteResult { .. } => "ProjectStudioProjectDeleteResult",
                Ps::MembersListRequest { .. } => "ProjectStudioMembersListRequest",
                Ps::MembersListResponse { .. } => "ProjectStudioMembersListResponse",
                Ps::MemberCandidatesRequest { .. } => "ProjectStudioMemberCandidatesRequest",
                Ps::MemberCandidatesResponse { .. } => "ProjectStudioMemberCandidatesResponse",
                Ps::MembersAddRequest { .. } => "ProjectStudioMembersAddRequest",
                Ps::MembersAddResponse { .. } => "ProjectStudioMembersAddResponse",
                Ps::MemberRoleSetRequest { .. } => "ProjectStudioMemberRoleSetRequest",
                Ps::MemberRoleSetResult { .. } => "ProjectStudioMemberRoleSetResult",
                Ps::MemberRemoveRequest { .. } => "ProjectStudioMemberRemoveRequest",
                Ps::MemberRemoveResult { .. } => "ProjectStudioMemberRemoveResult",
                Ps::OwnershipTransferRequest { .. } => "ProjectStudioOwnershipTransferRequest",
                Ps::OwnershipTransferResult { .. } => "ProjectStudioOwnershipTransferResult",
                Ps::CreatorGrantsListRequest => "ProjectStudioCreatorGrantsListRequest",
                Ps::CreatorGrantsListResponse { .. } => "ProjectStudioCreatorGrantsListResponse",
                Ps::CreatorGrantSetRequest { .. } => "ProjectStudioCreatorGrantSetRequest",
                Ps::CreatorGrantSetResult { .. } => "ProjectStudioCreatorGrantSetResult",
                Ps::SourcesListRequest { .. } => "ProjectStudioSourcesListRequest",
                Ps::SourcesListResponse { .. } => "ProjectStudioSourcesListResponse",
                Ps::SourceUploadChunkRequest { .. } => "ProjectStudioSourceUploadChunkRequest",
                Ps::SourceUploadChunkResponse { .. } => "ProjectStudioSourceUploadChunkResponse",
                Ps::SourceCreateRequest { .. } => "ProjectStudioSourceCreateRequest",
                Ps::SourceCreateResponse { .. } => "ProjectStudioSourceCreateResponse",
                Ps::SourceUpdateRequest { .. } => "ProjectStudioSourceUpdateRequest",
                Ps::SourceUpdateResponse { .. } => "ProjectStudioSourceUpdateResponse",
                Ps::SourceDeleteRequest { .. } => "ProjectStudioSourceDeleteRequest",
                Ps::SourceDeleteResult { .. } => "ProjectStudioSourceDeleteResult",
                Ps::SourceReingestRequest { .. } => "ProjectStudioSourceReingestRequest",
                Ps::SourceReingestResponse { .. } => "ProjectStudioSourceReingestResponse",
                Ps::IngestCancelRequest { .. } => "ProjectStudioIngestCancelRequest",
                Ps::IngestCancelResult { .. } => "ProjectStudioIngestCancelResult",
                Ps::IngestStatusRequest { .. } => "ProjectStudioIngestStatusRequest",
                Ps::IngestStatusResponse { .. } => "ProjectStudioIngestStatusResponse",
                Ps::SourceFilesListRequest { .. } => "ProjectStudioSourceFilesListRequest",
                Ps::SourceFilesListResponse { .. } => "ProjectStudioSourceFilesListResponse",
                Ps::SourceFileDeleteRequest { .. } => "ProjectStudioSourceFileDeleteRequest",
                Ps::SourceFileDeleteResult { .. } => "ProjectStudioSourceFileDeleteResult",
                Ps::SourceFilePreviewRequest { .. } => "ProjectStudioSourceFilePreviewRequest",
                Ps::SourceFilePreviewResponse { .. } => "ProjectStudioSourceFilePreviewResponse",
                Ps::KbSearchRequest { .. } => "ProjectStudioKbSearchRequest",
                Ps::KbSearchResponse { .. } => "ProjectStudioKbSearchResponse",
                Ps::OverviewRequest { .. } => "ProjectStudioOverviewRequest",
                Ps::OverviewResponse { .. } => "ProjectStudioOverviewResponse",
                Ps::ActivityListRequest { .. } => "ProjectStudioActivityListRequest",
                Ps::ActivityListResponse { .. } => "ProjectStudioActivityListResponse",
                Ps::ChatsListRequest { .. } => "ProjectStudioChatsListRequest",
                Ps::ChatsListResponse { .. } => "ProjectStudioChatsListResponse",
                Ps::ChatCreateRequest { .. } => "ProjectStudioChatCreateRequest",
                Ps::ChatCreateResponse { .. } => "ProjectStudioChatCreateResponse",
                Ps::ChatRenameRequest { .. } => "ProjectStudioChatRenameRequest",
                Ps::ChatRenameResult { .. } => "ProjectStudioChatRenameResult",
                Ps::ChatDeleteRequest { .. } => "ProjectStudioChatDeleteRequest",
                Ps::ChatDeleteResult { .. } => "ProjectStudioChatDeleteResult",
                Ps::ChatHistoryRequest { .. } => "ProjectStudioChatHistoryRequest",
                Ps::ChatHistoryResponse { .. } => "ProjectStudioChatHistoryResponse",
                Ps::SettingsGetRequest { .. } => "ProjectStudioSettingsGetRequest",
                Ps::SettingsGetResponse { .. } => "ProjectStudioSettingsGetResponse",
                Ps::SettingsSaveRequest { .. } => "ProjectStudioSettingsSaveRequest",
                Ps::SettingsSaveResult { .. } => "ProjectStudioSettingsSaveResult",
                Ps::TagSaveRequest { .. } => "ProjectStudioTagSaveRequest",
                Ps::TagSaveResponse { .. } => "ProjectStudioTagSaveResponse",
                Ps::TagDeleteRequest { .. } => "ProjectStudioTagDeleteRequest",
                Ps::TagDeleteResult { .. } => "ProjectStudioTagDeleteResult",
                Ps::IngestStreamRequest { .. } => "ProjectStudioIngestStreamRequest",
                Ps::IngestStreamChunk { .. } => "ProjectStudioIngestStreamChunk",
                Ps::IngestStreamEnd { .. } => "ProjectStudioIngestStreamEnd",
                Ps::ChatStreamRequest { .. } => "ProjectStudioChatStreamRequest",
                Ps::ChatStreamChunk { .. } => "ProjectStudioChatStreamChunk",
                Ps::ChatStreamEnd { .. } => "ProjectStudioChatStreamEnd",
                Ps::CasesListRequest { .. } => "ProjectStudioCasesListRequest",
                Ps::CasesListResponse { .. } => "ProjectStudioCasesListResponse",
                Ps::CaseGetRequest { .. } => "ProjectStudioCaseGetRequest",
                Ps::CaseGetResponse { .. } => "ProjectStudioCaseGetResponse",
                Ps::CaseSaveRequest { .. } => "ProjectStudioCaseSaveRequest",
                Ps::CaseSaveResponse { .. } => "ProjectStudioCaseSaveResponse",
                Ps::CaseStatusSetRequest { .. } => "ProjectStudioCaseStatusSetRequest",
                Ps::CaseStatusSetResult { .. } => "ProjectStudioCaseStatusSetResult",
                Ps::CasesBulkStatusRequest { .. } => "ProjectStudioCasesBulkStatusRequest",
                Ps::CasesBulkStatusResponse { .. } => "ProjectStudioCasesBulkStatusResponse",
                Ps::CaseDuplicateRequest { .. } => "ProjectStudioCaseDuplicateRequest",
                Ps::CaseDuplicateResponse { .. } => "ProjectStudioCaseDuplicateResponse",
                Ps::CaseDeleteRequest { .. } => "ProjectStudioCaseDeleteRequest",
                Ps::CaseDeleteResult { .. } => "ProjectStudioCaseDeleteResult",
                Ps::CaseVersionGetRequest { .. } => "ProjectStudioCaseVersionGetRequest",
                Ps::CaseVersionGetResponse { .. } => "ProjectStudioCaseVersionGetResponse",
                Ps::CaseRestoreVersionRequest { .. } => "ProjectStudioCaseRestoreVersionRequest",
                Ps::CaseRestoreVersionResponse { .. } => "ProjectStudioCaseRestoreVersionResponse",
                Ps::CasesImportCsvRequest { .. } => "ProjectStudioCasesImportCsvRequest",
                Ps::CasesImportCsvResponse { .. } => "ProjectStudioCasesImportCsvResponse",
                Ps::AttachmentGetRequest { .. } => "ProjectStudioAttachmentGetRequest",
                Ps::AttachmentGetResponse { .. } => "ProjectStudioAttachmentGetResponse",
                Ps::AttachmentUsageRequest { .. } => "ProjectStudioAttachmentUsageRequest",
                Ps::AttachmentUsageResponse { .. } => "ProjectStudioAttachmentUsageResponse",
                Ps::SuitesListRequest { .. } => "ProjectStudioSuitesListRequest",
                Ps::SuitesListResponse { .. } => "ProjectStudioSuitesListResponse",
                Ps::SuiteGetRequest { .. } => "ProjectStudioSuiteGetRequest",
                Ps::SuiteGetResponse { .. } => "ProjectStudioSuiteGetResponse",
                Ps::SuiteSaveRequest { .. } => "ProjectStudioSuiteSaveRequest",
                Ps::SuiteSaveResponse { .. } => "ProjectStudioSuiteSaveResponse",
                Ps::SuiteDeleteRequest { .. } => "ProjectStudioSuiteDeleteRequest",
                Ps::SuiteDeleteResult { .. } => "ProjectStudioSuiteDeleteResult",
                Ps::RunsListRequest { .. } => "ProjectStudioRunsListRequest",
                Ps::RunsListResponse { .. } => "ProjectStudioRunsListResponse",
                Ps::RunCreateRequest { .. } => "ProjectStudioRunCreateRequest",
                Ps::RunCreateResponse { .. } => "ProjectStudioRunCreateResponse",
                Ps::RunGetRequest { .. } => "ProjectStudioRunGetRequest",
                Ps::RunGetResponse { .. } => "ProjectStudioRunGetResponse",
                Ps::RunCloseRequest { .. } => "ProjectStudioRunCloseRequest",
                Ps::RunCloseResult { .. } => "ProjectStudioRunCloseResult",
                Ps::RunDeleteRequest { .. } => "ProjectStudioRunDeleteRequest",
                Ps::RunDeleteResult { .. } => "ProjectStudioRunDeleteResult",
                Ps::RunItemClaimRequest { .. } => "ProjectStudioRunItemClaimRequest",
                Ps::RunItemClaimResponse { .. } => "ProjectStudioRunItemClaimResponse",
                Ps::RunItemReleaseRequest { .. } => "ProjectStudioRunItemReleaseRequest",
                Ps::RunItemReleaseResult { .. } => "ProjectStudioRunItemReleaseResult",
                Ps::RunItemGetRequest { .. } => "ProjectStudioRunItemGetRequest",
                Ps::RunItemGetResponse { .. } => "ProjectStudioRunItemGetResponse",
                Ps::RunStepSetRequest { .. } => "ProjectStudioRunStepSetRequest",
                Ps::RunStepSetResult { .. } => "ProjectStudioRunStepSetResult",
                Ps::RunItemFinishRequest { .. } => "ProjectStudioRunItemFinishRequest",
                Ps::RunItemFinishResponse { .. } => "ProjectStudioRunItemFinishResponse",
                Ps::MyTestWorkRequest => "ProjectStudioMyTestWorkRequest",
                Ps::MyTestWorkResponse { .. } => "ProjectStudioMyTestWorkResponse",
                Ps::TasksListRequest { .. } => "ProjectStudioTasksListRequest",
                Ps::TasksListResponse { .. } => "ProjectStudioTasksListResponse",
                Ps::TaskGetRequest { .. } => "ProjectStudioTaskGetRequest",
                Ps::TaskGetResponse { .. } => "ProjectStudioTaskGetResponse",
                Ps::TaskSaveRequest { .. } => "ProjectStudioTaskSaveRequest",
                Ps::TaskSaveResponse { .. } => "ProjectStudioTaskSaveResponse",
                Ps::TaskDeleteRequest { .. } => "ProjectStudioTaskDeleteRequest",
                Ps::TaskDeleteResult { .. } => "ProjectStudioTaskDeleteResult",
                Ps::TaskArchiveRequest { .. } => "ProjectStudioTaskArchiveRequest",
                Ps::TaskTypesListRequest { .. } => "ProjectStudioTaskTypesListRequest",
                Ps::TaskTypeSaveRequest { .. } => "ProjectStudioTaskTypeSaveRequest",
                Ps::TaskEventsRequest { .. } => "ProjectStudioTaskEventsRequest",
                Ps::TaskLinksListRequest { .. } => "ProjectStudioTaskLinksListRequest",
                Ps::TaskLinkSaveRequest { .. } => "ProjectStudioTaskLinkSaveRequest",
                Ps::TaskLinkDeleteRequest { .. } => "ProjectStudioTaskLinkDeleteRequest",
                Ps::AttachmentUploadStatusRequest { .. } => "ProjectStudioAttachmentUploadStatusRequest",
                Ps::AttachmentUploadChunkRequest { .. } => "ProjectStudioAttachmentUploadChunkRequest",
                Ps::AttachmentUploadCancelRequest { .. } => "ProjectStudioAttachmentUploadCancelRequest",
                Ps::AttachmentPreviewRequest { .. } => "ProjectStudioAttachmentPreviewRequest",
                Ps::TaskArchiveResult { .. } => "ProjectStudioTaskArchiveResult",
                Ps::TaskHandoverRequest { .. } => "ProjectStudioTaskHandoverRequest",
                Ps::TaskHandoverResult { .. } => "ProjectStudioTaskHandoverResult",
                Ps::TaskTypesListResponse { .. } => "ProjectStudioTaskTypesListResponse",
                Ps::TaskTypeSaveResponse { .. } => "ProjectStudioTaskTypeSaveResponse",
                Ps::TaskEventsResponse { .. } => "ProjectStudioTaskEventsResponse",
                Ps::TaskLinksListResponse { .. } => "ProjectStudioTaskLinksListResponse",
                Ps::TaskLinkSaveResult { .. } => "ProjectStudioTaskLinkSaveResult",
                Ps::TaskLinkDeleteResult { .. } => "ProjectStudioTaskLinkDeleteResult",
                Ps::AttachmentUploadStatusResponse { .. } => "ProjectStudioAttachmentUploadStatusResponse",
                Ps::AttachmentUploadChunkResponse { .. } => "ProjectStudioAttachmentUploadChunkResponse",
                Ps::AttachmentUploadCancelResult { .. } => "ProjectStudioAttachmentUploadCancelResult",
                Ps::AttachmentPreviewResponse { .. } => "ProjectStudioAttachmentPreviewResponse",
                Ps::TaskCommentAddRequest { .. } => "ProjectStudioTaskCommentAddRequest",
                Ps::TaskCommentAddResponse { .. } => "ProjectStudioTaskCommentAddResponse",
                Ps::TaskCommentEditRequest { .. } => "ProjectStudioTaskCommentEditRequest",
                Ps::TaskCommentEditResult { .. } => "ProjectStudioTaskCommentEditResult",
                Ps::TaskCommentDeleteRequest { .. } => "ProjectStudioTaskCommentDeleteRequest",
                Ps::TaskCommentDeleteResult { .. } => "ProjectStudioTaskCommentDeleteResult",
                Ps::GenerationStartRequest { .. } => "ProjectStudioGenerationStartRequest",
                Ps::GenerationStartResponse { .. } => "ProjectStudioGenerationStartResponse",
                Ps::GenerationsListRequest { .. } => "ProjectStudioGenerationsListRequest",
                Ps::GenerationsListResponse { .. } => "ProjectStudioGenerationsListResponse",
                Ps::GenerationGetRequest { .. } => "ProjectStudioGenerationGetRequest",
                Ps::GenerationGetResponse { .. } => "ProjectStudioGenerationGetResponse",
                Ps::GenerationCancelRequest { .. } => "ProjectStudioGenerationCancelRequest",
                Ps::GenerationCancelResult { .. } => "ProjectStudioGenerationCancelResult",
                Ps::GenerationReviewRequest { .. } => "ProjectStudioGenerationReviewRequest",
                Ps::GenerationReviewResponse { .. } => "ProjectStudioGenerationReviewResponse",
                Ps::GenerationDeleteRequest { .. } => "ProjectStudioGenerationDeleteRequest",
                Ps::GenerationDeleteResult { .. } => "ProjectStudioGenerationDeleteResult",
                Ps::NotificationsListRequest { .. } => "ProjectStudioNotificationsListRequest",
                Ps::NotificationsListResponse { .. } => "ProjectStudioNotificationsListResponse",
                Ps::NotificationsMarkReadRequest { .. } => {
                    "ProjectStudioNotificationsMarkReadRequest"
                }
                Ps::NotificationsMarkReadResult { .. } => {
                    "ProjectStudioNotificationsMarkReadResult"
                }
                Ps::ReportQueryRequest { .. } => "ProjectStudioReportQueryRequest",
                Ps::ReportQueryResponse { .. } => "ProjectStudioReportQueryResponse",
                Ps::EnvironmentsListRequest { .. } => "ProjectStudioEnvironmentsListRequest",
                Ps::EnvironmentsListResponse { .. } => "ProjectStudioEnvironmentsListResponse",
                Ps::EnvironmentSaveRequest { .. } => "ProjectStudioEnvironmentSaveRequest",
                Ps::EnvironmentSaveResponse { .. } => "ProjectStudioEnvironmentSaveResponse",
                Ps::EnvironmentDeleteRequest { .. } => "ProjectStudioEnvironmentDeleteRequest",
                Ps::EnvironmentDeleteResult { .. } => "ProjectStudioEnvironmentDeleteResult",
                Ps::EnvApprovalsListRequest => "ProjectStudioEnvApprovalsListRequest",
                Ps::EnvApprovalsListResponse { .. } => "ProjectStudioEnvApprovalsListResponse",
                Ps::EnvApprovalDecideRequest { .. } => "ProjectStudioEnvApprovalDecideRequest",
                Ps::EnvApprovalDecideResult { .. } => "ProjectStudioEnvApprovalDecideResult",
                Ps::BuildProfileGetRequest { .. } => "ProjectStudioBuildProfileGetRequest",
                Ps::BuildProfileGetResponse { .. } => "ProjectStudioBuildProfileGetResponse",
                Ps::BuildProfileSaveRequest { .. } => "ProjectStudioBuildProfileSaveRequest",
                Ps::BuildProfileSaveResponse { .. } => "ProjectStudioBuildProfileSaveResponse",
                Ps::RunnersListRequest { .. } => "ProjectStudioRunnersListRequest",
                Ps::RunnersListResponse { .. } => "ProjectStudioRunnersListResponse",
                Ps::RunStartAutoRequest { .. } => "ProjectStudioRunStartAutoRequest",
                Ps::RunStartAutoResponse { .. } => "ProjectStudioRunStartAutoResponse",
                Ps::RunAutoGetRequest { .. } => "ProjectStudioRunAutoGetRequest",
                Ps::RunAutoGetResponse { .. } => "ProjectStudioRunAutoGetResponse",
                Ps::RunAutoCancelRequest { .. } => "ProjectStudioRunAutoCancelRequest",
                Ps::RunAutoCancelResult { .. } => "ProjectStudioRunAutoCancelResult",
                Ps::TryRunStartRequest { .. } => "ProjectStudioTryRunStartRequest",
                Ps::TryRunCancelRequest { .. } => "ProjectStudioTryRunCancelRequest",
                Ps::TryRunCancelResult { .. } => "ProjectStudioTryRunCancelResult",
                Ps::SourceRefreshRequest { .. } => "ProjectStudioSourceRefreshRequest",
                Ps::SourceRefreshResponse { .. } => "ProjectStudioSourceRefreshResponse",
                Ps::ApiSpecEndpointsRequest { .. } => "ProjectStudioApiSpecEndpointsRequest",
                Ps::ApiSpecEndpointsResponse { .. } => "ProjectStudioApiSpecEndpointsResponse",
                Ps::SourceSecretSetRequest { .. } => "ProjectStudioSourceSecretSetRequest",
                Ps::SourceSecretSetResult { .. } => "ProjectStudioSourceSecretSetResult",
                Ps::RunArtifactGetRequest { .. } => "ProjectStudioRunArtifactGetRequest",
                Ps::RunArtifactGetResponse { .. } => "ProjectStudioRunArtifactGetResponse",
                Ps::RunAutoStreamRequest { .. } => "ProjectStudioRunAutoStreamRequest",
                Ps::RunAutoStreamChunk { .. } => "ProjectStudioRunAutoStreamChunk",
                Ps::RunAutoStreamEnd { .. } => "ProjectStudioRunAutoStreamEnd",
                Ps::TryRunStreamChunk { .. } => "ProjectStudioTryRunStreamChunk",
                Ps::TryRunStreamEnd { .. } => "ProjectStudioTryRunStreamEnd",
                Ps::CodeAssistRequest { .. } => "ProjectStudioCodeAssistRequest",
                Ps::CodeAssistStreamChunk { .. } => "ProjectStudioCodeAssistStreamChunk",
                Ps::CodeAssistStreamEnd { .. } => "ProjectStudioCodeAssistStreamEnd",
                Ps::SchedulesListRequest { .. } => "ProjectStudioSchedulesListRequest",
                Ps::SchedulesListResponse { .. } => "ProjectStudioSchedulesListResponse",
                Ps::ScheduleSaveRequest { .. } => "ProjectStudioScheduleSaveRequest",
                Ps::ScheduleSaveResponse { .. } => "ProjectStudioScheduleSaveResponse",
                Ps::ScheduleDeleteRequest { .. } => "ProjectStudioScheduleDeleteRequest",
                Ps::ScheduleDeleteResult { .. } => "ProjectStudioScheduleDeleteResult",
                Ps::ScheduleSetEnabledRequest { .. } => "ProjectStudioScheduleSetEnabledRequest",
                Ps::ScheduleSetEnabledResult { .. } => "ProjectStudioScheduleSetEnabledResult",
                Ps::ScheduleRunNowRequest { .. } => "ProjectStudioScheduleRunNowRequest",
                Ps::ScheduleRunNowResponse { .. } => "ProjectStudioScheduleRunNowResponse",
                Ps::ScheduleRunsListRequest { .. } => "ProjectStudioScheduleRunsListRequest",
                Ps::ScheduleRunsListResponse { .. } => "ProjectStudioScheduleRunsListResponse",
                Ps::MlLinksListRequest { .. } => "ProjectStudioMlLinksListRequest",
                Ps::MlLinksListResponse { .. } => "ProjectStudioMlLinksListResponse",
                Ps::MlProjectCreateFromProjectRequest { .. } => {
                    "ProjectStudioMlProjectCreateFromProjectRequest"
                }
                Ps::MlProjectCreateFromProjectResponse { .. } => {
                    "ProjectStudioMlProjectCreateFromProjectResponse"
                }
                Ps::MlProjectCandidatesRequest { .. } => "ProjectStudioMlProjectCandidatesRequest",
                Ps::MlProjectCandidatesResponse { .. } => {
                    "ProjectStudioMlProjectCandidatesResponse"
                }
                Ps::MlLinkAttachRequest { .. } => "ProjectStudioMlLinkAttachRequest",
                Ps::MlLinkAttachResponse { .. } => "ProjectStudioMlLinkAttachResponse",
                Ps::MlLinkUpdateRequest { .. } => "ProjectStudioMlLinkUpdateRequest",
                Ps::MlLinkUpdateResult { .. } => "ProjectStudioMlLinkUpdateResult",
                Ps::MlLinkDetachRequest { .. } => "ProjectStudioMlLinkDetachRequest",
                Ps::MlLinkDetachResult { .. } => "ProjectStudioMlLinkDetachResult",
                Ps::MlLinkSyncNowRequest { .. } => "ProjectStudioMlLinkSyncNowRequest",
                Ps::MlLinkSyncNowResponse { .. } => "ProjectStudioMlLinkSyncNowResponse",
                Ps::TaskStatusSetRequest { .. } => "ProjectStudioTaskStatusSetRequest",
                Ps::TaskStatusSetResult { .. } => "ProjectStudioTaskStatusSetResult",
                Ps::ProjectExportStartRequest { .. } => "ProjectStudioProjectExportStartRequest",
                Ps::ProjectExportStartResponse { .. } => "ProjectStudioProjectExportStartResponse",
                Ps::ProjectExportStatusRequest { .. } => "ProjectStudioProjectExportStatusRequest",
                Ps::ProjectExportStatusResponse { .. } => {
                    "ProjectStudioProjectExportStatusResponse"
                }
                Ps::ProjectImportUploadChunkRequest { .. } => {
                    "ProjectStudioProjectImportUploadChunkRequest"
                }
                Ps::ProjectImportUploadChunkResponse { .. } => {
                    "ProjectStudioProjectImportUploadChunkResponse"
                }
                Ps::ProjectImportPreviewRequest { .. } => {
                    "ProjectStudioProjectImportPreviewRequest"
                }
                Ps::ProjectImportPreviewResponse { .. } => {
                    "ProjectStudioProjectImportPreviewResponse"
                }
                Ps::ProjectImportApplyRequest { .. } => "ProjectStudioProjectImportApplyRequest",
                Ps::ProjectImportApplyResponse { .. } => "ProjectStudioProjectImportApplyResponse",
                Ps::ProjectImportStatusRequest { .. } => "ProjectStudioProjectImportStatusRequest",
                Ps::ProjectImportStatusResponse { .. } => {
                    "ProjectStudioProjectImportStatusResponse"
                }
                Ps::ArchiveStreamRequest { .. } => "ProjectStudioArchiveStreamRequest",
                Ps::ArchiveStreamChunk { .. } => "ProjectStudioArchiveStreamChunk",
                Ps::ArchiveStreamEnd { .. } => "ProjectStudioArchiveStreamEnd",
                Ps::Access(payload) => {
                    use tentaflow_protocol::project_studio::access::ProjectAccessPayload as Access;
                    match payload {
                        Access::CatalogueGetRequest { .. } => "ProjectStudioCatalogueGetRequest",
                        Access::CatalogueGetResponse { .. } => "ProjectStudioCatalogueGetResponse",
                        Access::FunctionSaveRequest { .. } => "ProjectStudioFunctionSaveRequest",
                        Access::FunctionSaveResult { .. } => "ProjectStudioFunctionSaveResult",
                        Access::FunctionDeleteRequest { .. } => "ProjectStudioFunctionDeleteRequest",
                        Access::FunctionDeleteResult { .. } => "ProjectStudioFunctionDeleteResult",
                        Access::MemberAccessSetRequest { .. } => "ProjectStudioMemberAccessSetRequest",
                        Access::MemberAccessSetResult { .. } => "ProjectStudioMemberAccessSetResult",
                    }
                }

            }
        }
        MessageBody::CodeStudioBody(p) => {
            use tentaflow_protocol::code_studio::CodeStudioPayload as Cs;
            match p {
                Cs::WorkspacesListRequest { .. } => "CodeStudioWorkspacesListRequest",
                Cs::WorkspacesListResponse { .. } => "CodeStudioWorkspacesListResponse",
                Cs::WorkspaceCreateRequest { .. } => "CodeStudioWorkspaceCreateRequest",
                Cs::WorkspaceCreateResponse { .. } => "CodeStudioWorkspaceCreateResponse",
                Cs::WorkspaceGetRequest { .. } => "CodeStudioWorkspaceGetRequest",
                Cs::WorkspaceGetResponse { .. } => "CodeStudioWorkspaceGetResponse",
                Cs::WorkspaceRetryRequest { .. } => "CodeStudioWorkspaceRetryRequest",
                Cs::WorkspaceRetryResponse { .. } => "CodeStudioWorkspaceRetryResponse",
                Cs::WorkspaceArchiveRequest { .. } => "CodeStudioWorkspaceArchiveRequest",
                Cs::WorkspaceArchiveResponse { .. } => "CodeStudioWorkspaceArchiveResponse",
                Cs::WorkspaceMemberSetRequest { .. } => "CodeStudioWorkspaceMemberSetRequest",
                Cs::WorkspaceMemberRemoveRequest { .. } => "CodeStudioWorkspaceMemberRemoveRequest",
                Cs::WorkspaceMembersResponse { .. } => "CodeStudioWorkspaceMembersResponse",
                Cs::WorkspaceCreatorGrantSetRequest { .. } => {
                    "CodeStudioWorkspaceCreatorGrantSetRequest"
                }
                Cs::WorkspaceCreatorGrantResponse { .. } => {
                    "CodeStudioWorkspaceCreatorGrantResponse"
                }
                Cs::SessionsListRequest { .. } => "CodeStudioSessionsListRequest",
                Cs::SessionsListResponse { .. } => "CodeStudioSessionsListResponse",
                Cs::SessionOpenRequest { .. } => "CodeStudioSessionOpenRequest",
                Cs::SessionOpenResponse { .. } => "CodeStudioSessionOpenResponse",
                Cs::SessionCloseRequest { .. } => "CodeStudioSessionCloseRequest",
                Cs::SessionCloseResponse { .. } => "CodeStudioSessionCloseResponse",
                Cs::FileTreeRequest { .. } => "CodeStudioFileTreeRequest",
                Cs::FileTreeResponse { .. } => "CodeStudioFileTreeResponse",
                Cs::FileReadRequest { .. } => "CodeStudioFileReadRequest",
                Cs::FileReadResponse { .. } => "CodeStudioFileReadResponse",
                Cs::FileWriteRequest { .. } => "CodeStudioFileWriteRequest",
                Cs::FileWriteResponse { .. } => "CodeStudioFileWriteResponse",
                Cs::FileCreateRequest { .. } => "CodeStudioFileCreateRequest",
                Cs::FileDeleteRequest { .. } => "CodeStudioFileDeleteRequest",
                Cs::FileRenameRequest { .. } => "CodeStudioFileRenameRequest",
                Cs::FileMkdirRequest { .. } => "CodeStudioFileMkdirRequest",
                Cs::FileMutationResponse { .. } => "CodeStudioFileMutationResponse",
                Cs::FileGrepRequest { .. } => "CodeStudioFileGrepRequest",
                Cs::FileGrepResponse { .. } => "CodeStudioFileGrepResponse",
                Cs::GitStatusRequest { .. } => "CodeStudioGitStatusRequest",
                Cs::GitStatusResponse { .. } => "CodeStudioGitStatusResponse",
                Cs::GitLogRequest { .. } => "CodeStudioGitLogRequest",
                Cs::GitLogResponse { .. } => "CodeStudioGitLogResponse",
                Cs::GitBranchesRequest { .. } => "CodeStudioGitBranchesRequest",
                Cs::GitBranchesResponse { .. } => "CodeStudioGitBranchesResponse",
                Cs::GitDiffRequest { .. } => "CodeStudioGitDiffRequest",
                Cs::GitDiffResponse { .. } => "CodeStudioGitDiffResponse",
                Cs::GitCommitRequest { .. } => "CodeStudioGitCommitRequest",
                Cs::GitCommitResponse { .. } => "CodeStudioGitCommitResponse",
                Cs::GitPushRequest { .. } => "CodeStudioGitPushRequest",
                Cs::GitPushResponse { .. } => "CodeStudioGitPushResponse",
                Cs::GitSyncRequest { .. } => "CodeStudioGitSyncRequest",
                Cs::GitSyncResponse { .. } => "CodeStudioGitSyncResponse",
                Cs::GitMergeRequest { .. } => "CodeStudioGitMergeRequest",
                Cs::GitMergeResponse { .. } => "CodeStudioGitMergeResponse",
                Cs::GitMergeFinalizeRequest { .. } => "CodeStudioGitMergeFinalizeRequest",
                Cs::GitMergeFinalizeResponse { .. } => "CodeStudioGitMergeFinalizeResponse",
                Cs::GitMergeAbandonRequest { .. } => "CodeStudioGitMergeAbandonRequest",
                Cs::WorktreesListRequest { .. } => "CodeStudioWorktreesListRequest",
                Cs::WorktreesListResponse { .. } => "CodeStudioWorktreesListResponse",
                Cs::PatchSetsListRequest { .. } => "CodeStudioPatchSetsListRequest",
                Cs::PatchSetsListResponse { .. } => "CodeStudioPatchSetsListResponse",
                Cs::PatchSetGetRequest { .. } => "CodeStudioPatchSetGetRequest",
                Cs::PatchSetGetResponse { .. } => "CodeStudioPatchSetGetResponse",
                Cs::PatchDecideRequest { .. } => "CodeStudioPatchDecideRequest",
                Cs::PatchDecideResponse { .. } => "CodeStudioPatchDecideResponse",
                Cs::PatchSetAbandonRequest { .. } => "CodeStudioPatchSetAbandonRequest",
                Cs::SessionTimelineRequest { .. } => "CodeStudioSessionTimelineRequest",
                Cs::SessionTimelineResponse { .. } => "CodeStudioSessionTimelineResponse",
                Cs::SessionOperationsRequest { .. } => "CodeStudioSessionOperationsRequest",
                Cs::SessionOperationsResponse { .. } => "CodeStudioSessionOperationsResponse",
                Cs::OperationResolveRequest { .. } => "CodeStudioOperationResolveRequest",
                Cs::OperationResolveResponse { .. } => "CodeStudioOperationResolveResponse",
                Cs::ApprovalsListRequest { .. } => "CodeStudioApprovalsListRequest",
                Cs::ApprovalsListResponse { .. } => "CodeStudioApprovalsListResponse",
                Cs::ApprovalDecideRequest { .. } => "CodeStudioApprovalDecideRequest",
                Cs::ApprovalDecideResponse { .. } => "CodeStudioApprovalDecideResponse",
                Cs::SessionGrantsListRequest { .. } => "CodeStudioSessionGrantsListRequest",
                Cs::SessionGrantsListResponse { .. } => "CodeStudioSessionGrantsListResponse",
                Cs::SessionGrantRevokeRequest { .. } => "CodeStudioSessionGrantRevokeRequest",
                Cs::WorkspaceAllowlistListRequest { .. } => {
                    "CodeStudioWorkspaceAllowlistListRequest"
                }
                Cs::WorkspaceAllowlistListResponse { .. } => {
                    "CodeStudioWorkspaceAllowlistListResponse"
                }
                Cs::WorkspaceAllowlistSetRequest { .. } => "CodeStudioWorkspaceAllowlistSetRequest",
                Cs::WorkspaceAllowlistRemoveRequest { .. } => {
                    "CodeStudioWorkspaceAllowlistRemoveRequest"
                }
                Cs::SessionRunsRequest { .. } => "CodeStudioSessionRunsRequest",
                Cs::SessionTasksRequest { .. } => "CodeStudioSessionTasksRequest",
                Cs::SessionRunsResponse { .. } => "CodeStudioSessionRunsResponse",
                Cs::SessionTasksResponse { .. } => "CodeStudioSessionTasksResponse",
                Cs::SessionMessageSendRequest { .. } => "CodeStudioSessionMessageSendRequest",
                Cs::SessionMessageSendResponse { .. } => "CodeStudioSessionMessageSendResponse",
                Cs::SessionCancelRequest { .. } => "CodeStudioSessionCancelRequest",
                Cs::SessionCancelResponse { .. } => "CodeStudioSessionCancelResponse",
                Cs::SessionAutonomySetRequest { .. } => "CodeStudioSessionAutonomySetRequest",
                Cs::SessionAutonomySetResponse { .. } => "CodeStudioSessionAutonomySetResponse",
                Cs::ExecStartRequest { .. } => "CodeStudioExecStartRequest",
                Cs::ExecStartResponse { .. } => "CodeStudioExecStartResponse",
                Cs::ExecCancelRequest { .. } => "CodeStudioExecCancelRequest",
                Cs::ExecCancelResponse { .. } => "CodeStudioExecCancelResponse",
                Cs::ExecOutputRequest { .. } => "CodeStudioExecOutputRequest",
                Cs::ExecOutputResponse { .. } => "CodeStudioExecOutputResponse",
                Cs::TerminalOpenRequest { .. } => "CodeStudioTerminalOpenRequest",
                Cs::TerminalOpenResponse { .. } => "CodeStudioTerminalOpenResponse",
                Cs::TerminalInputRequest { .. } => "CodeStudioTerminalInputRequest",
                Cs::TerminalResizeRequest { .. } => "CodeStudioTerminalResizeRequest",
                Cs::TerminalCloseRequest { .. } => "CodeStudioTerminalCloseRequest",
                Cs::TerminalSnapshotRequest { .. } => "CodeStudioTerminalSnapshotRequest",
                Cs::TerminalSnapshotResponse { .. } => "CodeStudioTerminalSnapshotResponse",
                Cs::WorkspaceSettingsUpdateRequest { .. } => {
                    "CodeStudioWorkspaceSettingsUpdateRequest"
                }
                Cs::WorkspaceSettingsUpdateResponse { .. } => {
                    "CodeStudioWorkspaceSettingsUpdateResponse"
                }
                Cs::WorkspaceSecretSetRequest { .. } => "CodeStudioWorkspaceSecretSetRequest",
                Cs::WorkspaceSecretSetResponse { .. } => "CodeStudioWorkspaceSecretSetResponse",
                Cs::WorkspaceDeleteRequest { .. } => "CodeStudioWorkspaceDeleteRequest",
                Cs::WorkspaceDeleteResponse { .. } => "CodeStudioWorkspaceDeleteResponse",
                Cs::IndexStatusRequest { .. } => "CodeStudioIndexStatusRequest",
                Cs::IndexStatusResponse { .. } => "CodeStudioIndexStatusResponse",
                Cs::IndexRebuildRequest { .. } => "CodeStudioIndexRebuildRequest",
                Cs::IndexRebuildResponse { .. } => "CodeStudioIndexRebuildResponse",
                Cs::CodeSearchRequest { .. } => "CodeStudioCodeSearchRequest",
                Cs::CodeSearchResponse { .. } => "CodeStudioCodeSearchResponse",
                Cs::SessionStreamRequest { .. } => "CodeStudioSessionStreamRequest",
                Cs::SessionStreamEvent { .. } => "CodeStudioSessionStreamEvent",
                Cs::SessionStreamEnd { .. } => "CodeStudioSessionStreamEnd",
                Cs::TerminalStreamRequest { .. } => "CodeStudioTerminalStreamRequest",
                Cs::TerminalStreamSnapshot { .. } => "CodeStudioTerminalStreamSnapshot",
                Cs::TerminalStreamDelta { .. } => "CodeStudioTerminalStreamDelta",
                Cs::TerminalStreamEnd { .. } => "CodeStudioTerminalStreamEnd",
                Cs::IndexStreamRequest { .. } => "CodeStudioIndexStreamRequest",
                Cs::IndexStreamEnd { .. } => "CodeStudioIndexStreamEnd",
                Cs::PatchBlobGetRequest { .. } => "CodeStudioPatchBlobGetRequest",
                Cs::PatchBlobGetResponse { .. } => "CodeStudioPatchBlobGetResponse",
                Cs::TerminalsListRequest { .. } => "CodeStudioTerminalsListRequest",
                Cs::TerminalsListResponse { .. } => "CodeStudioTerminalsListResponse",
                Cs::WorkspaceMemberCandidatesRequest { .. } => {
                    "CodeStudioWorkspaceMemberCandidatesRequest"
                }
                Cs::WorkspaceMemberCandidatesResponse { .. } => {
                    "CodeStudioWorkspaceMemberCandidatesResponse"
                }
                Cs::IndexStreamProgress { .. } => "CodeStudioIndexStreamProgress",
                Cs::ProjectLinkListRequest { .. } => "CodeStudioProjectLinkListRequest",
                Cs::ProjectLinkListResponse { .. } => "CodeStudioProjectLinkListResponse",
                Cs::ProjectLinkSetRequest { .. } => "CodeStudioProjectLinkSetRequest",
                Cs::RepoTreeRequest { .. } => "CodeStudioRepoTreeRequest",
                Cs::RepoTreeResponse { .. } => "CodeStudioRepoTreeResponse",
                Cs::ProcessSandboxRepairRequest { .. } => "CodeStudioProcessSandboxRepairRequest",
                Cs::ProcessSandboxRepairResponse { .. } => "CodeStudioProcessSandboxRepairResponse",
            }
        }
        MessageBody::BusBody(env) => {
            use tentaflow_protocol::BusPayload as Bp;
            // plan-app-platform §3.1/§7 W7: `BusBody` now carries a
            // `BusEnvelope { instance_id, payload }`, not a bare
            // `BusPayload` - the variant NAME table below is keyed off the
            // payload alone, same as before the envelope existed.
            match &env.payload {
                Bp::TopicListRequest => "BusTopicListRequest",
                Bp::TopicListResponse { .. } => "BusTopicListResponse",
                Bp::TopicCreateRequest { .. } => "BusTopicCreateRequest",
                Bp::TopicCreateResponse { .. } => "BusTopicCreateResponse",
                Bp::TopicUpdateRequest { .. } => "BusTopicUpdateRequest",
                Bp::TopicUpdateResponse { .. } => "BusTopicUpdateResponse",
                Bp::TopicDeleteRequest { .. } => "BusTopicDeleteRequest",
                Bp::TopicDeleteResponse => "BusTopicDeleteResponse",
                Bp::TopicDetailRequest { .. } => "BusTopicDetailRequest",
                Bp::TopicDetailResponse { .. } => "BusTopicDetailResponse",
                Bp::GroupListRequest => "BusGroupListRequest",
                Bp::GroupListResponse { .. } => "BusGroupListResponse",
                Bp::GroupDetailRequest { .. } => "BusGroupDetailRequest",
                Bp::GroupDetailResponse { .. } => "BusGroupDetailResponse",
                Bp::GroupPauseRequest { .. } => "BusGroupPauseRequest",
                Bp::GroupPauseResponse => "BusGroupPauseResponse",
                Bp::GroupResumeRequest { .. } => "BusGroupResumeRequest",
                Bp::GroupResumeResponse => "BusGroupResumeResponse",
                Bp::OffsetResetRequest { .. } => "BusOffsetResetRequest",
                Bp::OffsetResetResponse { .. } => "BusOffsetResetResponse",
                Bp::MessagesBrowseRequest { .. } => "BusMessagesBrowseRequest",
                Bp::MessagesBrowseResponse { .. } => "BusMessagesBrowseResponse",
                Bp::DlqListRequest { .. } => "BusDlqListRequest",
                Bp::DlqListResponse { .. } => "BusDlqListResponse",
                Bp::DlqRetryRequest { .. } => "BusDlqRetryRequest",
                Bp::DlqRetryResponse { .. } => "BusDlqRetryResponse",
                Bp::DlqDiscardRequest { .. } => "BusDlqDiscardRequest",
                Bp::DlqDiscardResponse => "BusDlqDiscardResponse",
                Bp::DlqRetryAllRequest { .. } => "BusDlqRetryAllRequest",
                Bp::DlqRetryAllResponse { .. } => "BusDlqRetryAllResponse",
                Bp::AclListRequest { .. } => "BusAclListRequest",
                Bp::AclListResponse { .. } => "BusAclListResponse",
                Bp::AclSetRequest { .. } => "BusAclSetRequest",
                Bp::AclSetResponse => "BusAclSetResponse",
                Bp::FieldPolicyListRequest { .. } => "BusFieldPolicyListRequest",
                Bp::FieldPolicyListResponse { .. } => "BusFieldPolicyListResponse",
                Bp::FieldPolicySetRequest { .. } => "BusFieldPolicySetRequest",
                Bp::FieldPolicySetResponse => "BusFieldPolicySetResponse",
                Bp::FieldPolicyDeleteRequest { .. } => "BusFieldPolicyDeleteRequest",
                Bp::FieldPolicyDeleteResponse => "BusFieldPolicyDeleteResponse",
                Bp::StatsSnapshotRequest => "BusStatsSnapshotRequest",
                Bp::StatsSnapshotResponse { .. } => "BusStatsSnapshotResponse",
                Bp::QuotaGetRequest => "BusQuotaGetRequest",
                Bp::QuotaGetResponse { .. } => "BusQuotaGetResponse",
                Bp::QuotaSetRequest { .. } => "BusQuotaSetRequest",
                Bp::QuotaSetResponse { .. } => "BusQuotaSetResponse",
                Bp::CapabilitiesRequest => "BusCapabilitiesRequest",
                Bp::CapabilitiesResponse { .. } => "BusCapabilitiesResponse",
                Bp::ReplicaListRequest { .. } => "BusReplicaListRequest",
                Bp::ReplicaListResponse { .. } => "BusReplicaListResponse",
                Bp::ReassignRequest { .. } => "BusReassignRequest",
                Bp::ReassignResponse { .. } => "BusReassignResponse",
                Bp::LeaderTransferRequest { .. } => "BusLeaderTransferRequest",
                Bp::LeaderTransferResponse { .. } => "BusLeaderTransferResponse",
                Bp::LeaderBalancePlanRequest { .. } => "BusLeaderBalancePlanRequest",
                Bp::LeaderBalancePlanResponse { .. } => "BusLeaderBalancePlanResponse",
                Bp::LeaderBalanceApplyRequest { .. } => "BusLeaderBalanceApplyRequest",
                Bp::LeaderBalanceApplyResponse { .. } => "BusLeaderBalanceApplyResponse",
                Bp::SchemaSubjectListRequest {} => "BusSchemaSubjectListRequest",
                Bp::SchemaSubjectListResponse { .. } => "BusSchemaSubjectListResponse",
                Bp::SchemaVersionListRequest { .. } => "BusSchemaVersionListRequest",
                Bp::SchemaVersionListResponse { .. } => "BusSchemaVersionListResponse",
                Bp::SchemaGetRequest { .. } => "BusSchemaGetRequest",
                Bp::SchemaGetResponse { .. } => "BusSchemaGetResponse",
                Bp::SchemaDerivedGetRequest { .. } => "BusSchemaDerivedGetRequest",
                Bp::SchemaDerivedGetResponse { .. } => "BusSchemaDerivedGetResponse",
                Bp::SchemaForRecordGetRequest { .. } => "BusSchemaForRecordGetRequest",
                Bp::SchemaForRecordGetResponse { .. } => "BusSchemaForRecordGetResponse",
                Bp::SchemaFieldsGetRequest { .. } => "BusSchemaFieldsGetRequest",
                Bp::SchemaFieldsGetResponse { .. } => "BusSchemaFieldsGetResponse",
                Bp::SchemaRegisterRequest { .. } => "BusSchemaRegisterRequest",
                Bp::SchemaRegisterResponse { .. } => "BusSchemaRegisterResponse",
                Bp::SchemaCompatibilitySetRequest { .. } => "BusSchemaCompatibilitySetRequest",
                Bp::SchemaCompatibilitySetResponse => "BusSchemaCompatibilitySetResponse",
                Bp::SchemaDeleteRequest { .. } => "BusSchemaDeleteRequest",
                Bp::SchemaDeleteResponse { .. } => "BusSchemaDeleteResponse",
                Bp::LagHistoryRequest { .. } => "BusLagHistoryRequest",
                Bp::LagHistoryResponse { .. } => "BusLagHistoryResponse",
                Bp::OffsetForTimestampRequest { .. } => "BusOffsetForTimestampRequest",
                Bp::OffsetForTimestampResponse { .. } => "BusOffsetForTimestampResponse",
                Bp::SubjectDirectoryRequest { .. } => "BusSubjectDirectoryRequest",
                Bp::SubjectDirectoryResponse { .. } => "BusSubjectDirectoryResponse",
                Bp::FieldPolicyPreviewRequest { .. } => "BusFieldPolicyPreviewRequest",
                Bp::FieldPolicyPreviewResponse { .. } => "BusFieldPolicyPreviewResponse",
                Bp::FieldHashKeyInfoRequest {} => "BusFieldHashKeyInfoRequest",
                Bp::FieldHashKeyInfoResponse { .. } => "BusFieldHashKeyInfoResponse",
                Bp::FieldHashKeyRotateRequest { .. } => "BusFieldHashKeyRotateRequest",
                Bp::FieldHashKeyRotateResponse { .. } => "BusFieldHashKeyRotateResponse",
                Bp::BridgeListRequest { .. } => "BusBridgeListRequest",
                Bp::BridgeListResponse { .. } => "BusBridgeListResponse",
                Bp::BridgeGetRequest { .. } => "BusBridgeGetRequest",
                Bp::BridgeGetResponse { .. } => "BusBridgeGetResponse",
                Bp::BridgeCreateRequest { .. } => "BusBridgeCreateRequest",
                Bp::BridgeCreateResponse { .. } => "BusBridgeCreateResponse",
                Bp::BridgeUpdateRequest { .. } => "BusBridgeUpdateRequest",
                Bp::BridgeUpdateResponse { .. } => "BusBridgeUpdateResponse",
                Bp::BridgeDeleteRequest { .. } => "BusBridgeDeleteRequest",
                Bp::BridgeDeleteResponse { .. } => "BusBridgeDeleteResponse",
                Bp::BridgeSetEnabledRequest { .. } => "BusBridgeSetEnabledRequest",
                Bp::BridgeSetEnabledResponse { .. } => "BusBridgeSetEnabledResponse",
                Bp::BridgeSecretSetRequest { .. } => "BusBridgeSecretSetRequest",
                Bp::BridgeSecretSetResponse { .. } => "BusBridgeSecretSetResponse",
                Bp::BridgeSecretClearRequest { .. } => "BusBridgeSecretClearRequest",
                Bp::BridgeSecretClearResponse { .. } => "BusBridgeSecretClearResponse",
                Bp::BridgeRouteSetRequest { .. } => "BusBridgeRouteSetRequest",
                Bp::BridgeRouteSetResponse { .. } => "BusBridgeRouteSetResponse",
                Bp::BridgeRouteRemoveRequest { .. } => "BusBridgeRouteRemoveRequest",
                Bp::BridgeRouteRemoveResponse { .. } => "BusBridgeRouteRemoveResponse",
                Bp::BridgeStatusRequest { .. } => "BusBridgeStatusRequest",
                Bp::BridgeStatusResponse { .. } => "BusBridgeStatusResponse",
                Bp::BridgeTestRequest { .. } => "BusBridgeTestRequest",
                Bp::BridgeTestResponse { .. } => "BusBridgeTestResponse",
                Bp::BridgeKeySetActiveRequest { .. } => "BusBridgeKeySetActiveRequest",
                Bp::BridgeKeySetActiveResponse { .. } => "BusBridgeKeySetActiveResponse",
                Bp::BridgeCursorResetRequest { .. } => "BusBridgeCursorResetRequest",
                Bp::BridgeCursorResetResponse { .. } => "BusBridgeCursorResetResponse",
            }
        }
        MessageBody::TentaNasBody(p) => {
            use tentaflow_protocol::tentanas::TentaNasPayload as Tn;
            match p {
                Tn::NodesListRequest { .. } => "TentaNasNodesListRequest",
                Tn::NodesListResponse { .. } => "TentaNasNodesListResponse",
                Tn::EnvironmentRequest { .. } => "TentaNasEnvironmentRequest",
                Tn::EnvironmentResponse { .. } => "TentaNasEnvironmentResponse",
                Tn::ElevationPlanRequest { .. } => "TentaNasElevationPlanRequest",
                Tn::ElevationPlanResponse { .. } => "TentaNasElevationPlanResponse",
                Tn::ElevationProvisionRequest { .. } => "TentaNasElevationProvisionRequest",
                Tn::ElevationArmRequest { .. } => "TentaNasElevationArmRequest",
                Tn::ElevationDisarmRequest { .. } => "TentaNasElevationDisarmRequest",
                Tn::ElevationRemoveRequest { .. } => "TentaNasElevationRemoveRequest",
                Tn::ElevationResponse { .. } => "TentaNasElevationResponse",
                Tn::PackagesInstallRequest { .. } => "TentaNasPackagesInstallRequest",
                Tn::JobsListRequest { .. } => "TentaNasJobsListRequest",
                Tn::JobsListResponse { .. } => "TentaNasJobsListResponse",
                Tn::JobGetRequest { .. } => "TentaNasJobGetRequest",
                Tn::JobCancelRequest { .. } => "TentaNasJobCancelRequest",
                Tn::JobResponse { .. } => "TentaNasJobResponse",
                Tn::DisksListRequest { .. } => "TentaNasDisksListRequest",
                Tn::DisksListResponse { .. } => "TentaNasDisksListResponse",
                Tn::DiskGetRequest { .. } => "TentaNasDiskGetRequest",
                Tn::DiskGetResponse { .. } => "TentaNasDiskGetResponse",
                Tn::DiskSmartTestRequest { .. } => "TentaNasDiskSmartTestRequest",
                Tn::DiskSmartTestBatchRequest { .. } => "TentaNasDiskSmartTestBatchRequest",
                Tn::DiskLocateRequest { .. } => "TentaNasDiskLocateRequest",
                Tn::DiskLocateResponse { .. } => "TentaNasDiskLocateResponse",
                Tn::DiskWipePlanRequest { .. } => "TentaNasDiskWipePlanRequest",
                Tn::DiskWipePlanResponse { .. } => "TentaNasDiskWipePlanResponse",
                Tn::DiskWipeRequest { .. } => "TentaNasDiskWipeRequest",
                Tn::AlertsListRequest { .. } => "TentaNasAlertsListRequest",
                Tn::AlertsListResponse { .. } => "TentaNasAlertsListResponse",
                Tn::AlertAckRequest { .. } => "TentaNasAlertAckRequest",
                Tn::PoolsListRequest { .. } => "TentaNasPoolsListRequest",
                Tn::PoolsListResponse { .. } => "TentaNasPoolsListResponse",
                Tn::PoolGetRequest { .. } => "TentaNasPoolGetRequest",
                Tn::PoolGetResponse { .. } => "TentaNasPoolGetResponse",
                Tn::PoolPlanRequest { .. } => "TentaNasPoolPlanRequest",
                Tn::PoolPlanResponse { .. } => "TentaNasPoolPlanResponse",
                Tn::PoolCreateRequest { .. } => "TentaNasPoolCreateRequest",
                Tn::PoolDestroyRequest { .. } => "TentaNasPoolDestroyRequest",
                Tn::PoolScrubRequest { .. } => "TentaNasPoolScrubRequest",
                Tn::PoolExportRequest { .. } => "TentaNasPoolExportRequest",
                Tn::PoolImportScanRequest { .. } => "TentaNasPoolImportScanRequest",
                Tn::PoolImportScanResponse { .. } => "TentaNasPoolImportScanResponse",
                Tn::PoolImportRequest { .. } => "TentaNasPoolImportRequest",
                Tn::PoolAddVdevRequest { .. } => "TentaNasPoolAddVdevRequest",
                Tn::PoolExpandVdevRequest { .. } => "TentaNasPoolExpandVdevRequest",
                Tn::PoolRemoveVdevRequest { .. } => "TentaNasPoolRemoveVdevRequest",
                Tn::PoolReplaceDiskRequest { .. } => "TentaNasPoolReplaceDiskRequest",
                Tn::PoolDeviceStateRequest { .. } => "TentaNasPoolDeviceStateRequest",
                Tn::PoolDetachRequest { .. } => "TentaNasPoolDetachRequest",
                Tn::PoolSetPropertiesRequest { .. } => "TentaNasPoolSetPropertiesRequest",
                Tn::ScrubScheduleSetRequest { .. } => "TentaNasScrubScheduleSetRequest",
                Tn::DatasetsListRequest { .. } => "TentaNasDatasetsListRequest",
                Tn::DatasetsListResponse { .. } => "TentaNasDatasetsListResponse",
                Tn::DatasetGetRequest { .. } => "TentaNasDatasetGetRequest",
                Tn::DatasetGetResponse { .. } => "TentaNasDatasetGetResponse",
                Tn::DatasetCreateRequest { .. } => "TentaNasDatasetCreateRequest",
                Tn::DatasetSetPropertiesRequest { .. } => "TentaNasDatasetSetPropertiesRequest",
                Tn::DatasetDestroyRequest { .. } => "TentaNasDatasetDestroyRequest",
                Tn::DatasetKeyRequest { .. } => "TentaNasDatasetKeyRequest",
                Tn::DatasetMountRequest { .. } => "TentaNasDatasetMountRequest",
                Tn::SnapshotsListRequest { .. } => "TentaNasSnapshotsListRequest",
                Tn::SnapshotsListResponse { .. } => "TentaNasSnapshotsListResponse",
                Tn::SnapshotCreateRequest { .. } => "TentaNasSnapshotCreateRequest",
                Tn::SnapshotDestroyRequest { .. } => "TentaNasSnapshotDestroyRequest",
                Tn::SnapshotRollbackRequest { .. } => "TentaNasSnapshotRollbackRequest",
                Tn::SnapshotCloneRequest { .. } => "TentaNasSnapshotCloneRequest",
                Tn::SnapshotScheduleSetRequest { .. } => "TentaNasSnapshotScheduleSetRequest",
                Tn::SnapshotScheduleDeleteRequest { .. } => "TentaNasSnapshotScheduleDeleteRequest",
                Tn::SnapshotScheduleResponse { .. } => "TentaNasSnapshotScheduleResponse",
                Tn::SnapshotSchedulesListRequest { .. } => "TentaNasSnapshotSchedulesListRequest",
                Tn::SnapshotSchedulesListResponse { .. } => "TentaNasSnapshotSchedulesListResponse",
                Tn::SchedulesListRequest { .. } => "TentaNasSchedulesListRequest",
                Tn::SchedulesListResponse { .. } => "TentaNasSchedulesListResponse",
                Tn::SmartScheduleSetRequest { .. } => "TentaNasSmartScheduleSetRequest",
                Tn::SmartScheduleResponse { .. } => "TentaNasSmartScheduleResponse",
                Tn::SharesListRequest { .. } => "TentaNasSharesListRequest",
                Tn::SharesListResponse { .. } => "TentaNasSharesListResponse",
                Tn::ShareGetRequest { .. } => "TentaNasShareGetRequest",
                Tn::ShareGetResponse { .. } => "TentaNasShareGetResponse",
                Tn::ShareCreateRequest { .. } => "TentaNasShareCreateRequest",
                Tn::ShareUpdateRequest { .. } => "TentaNasShareUpdateRequest",
                Tn::ShareDeleteRequest { .. } => "TentaNasShareDeleteRequest",
                Tn::ShareBrowseRequest { .. } => "TentaNasShareBrowseRequest",
                Tn::ShareBrowseResponse { .. } => "TentaNasShareBrowseResponse",
                Tn::ShareMountsRefreshRequest { .. } => "TentaNasShareMountsRefreshRequest",
                Tn::ShareUsersListRequest { .. } => "TentaNasShareUsersListRequest",
                Tn::ShareUsersListResponse { .. } => "TentaNasShareUsersListResponse",
                Tn::ShareUserSetRequest { .. } => "TentaNasShareUserSetRequest",
                Tn::ShareUserDeleteRequest { .. } => "TentaNasShareUserDeleteRequest",
                Tn::FleetMountsListRequest { .. } => "TentaNasFleetMountsListRequest",
                Tn::FleetMountsListResponse { .. } => "TentaNasFleetMountsListResponse",
                Tn::FleetMountRetryRequest { .. } => "TentaNasFleetMountRetryRequest",
                Tn::ConfigExportRequest { .. } => "TentaNasConfigExportRequest",
                Tn::ConfigExportResponse { .. } => "TentaNasConfigExportResponse",
                Tn::ConfigImportPlanRequest { .. } => "TentaNasConfigImportPlanRequest",
                Tn::ConfigImportPlanResponse { .. } => "TentaNasConfigImportPlanResponse",
                Tn::ConfigImportApplyRequest { .. } => "TentaNasConfigImportApplyRequest",
                Tn::ArcStatsRequest { .. } => "TentaNasArcStatsRequest",
                Tn::ArcStatsResponse { .. } => "TentaNasArcStatsResponse",
                Tn::ArcLimitSetRequest { .. } => "TentaNasArcLimitSetRequest",
                Tn::ElevationCatalogRequest { .. } => "TentaNasElevationCatalogRequest",
                Tn::ElevationCatalogResponse { .. } => "TentaNasElevationCatalogResponse",
                Tn::SnapshotBrowseRequest { .. } => "TentaNasSnapshotBrowseRequest",
                Tn::SnapshotBrowseResponse { .. } => "TentaNasSnapshotBrowseResponse",
                Tn::ApprovalsListRequest { .. } => "TentaNasApprovalsListRequest",
                Tn::ApprovalsListResponse { .. } => "TentaNasApprovalsListResponse",
                Tn::ApprovalPendingResponse { .. } => "TentaNasApprovalPendingResponse",
                Tn::ApprovalDecideRequest { .. } => "TentaNasApprovalDecideRequest",
                Tn::ApprovalSettingsSetRequest { .. } => "TentaNasApprovalSettingsSetRequest",
                Tn::SnapshotProtectionReleaseRequest { .. } => {
                    "TentaNasSnapshotProtectionReleaseRequest"
                }
                Tn::AccessLogRequest { .. } => "TentaNasAccessLogRequest",
                Tn::AccessLogResponse { .. } => "TentaNasAccessLogResponse",
                Tn::AlertForwardSetRequest { .. } => "TentaNasAlertForwardSetRequest",
                Tn::PoolTrimRequest { .. } => "TentaNasPoolTrimRequest",
                Tn::TrimScheduleSetRequest { .. } => "TentaNasTrimScheduleSetRequest",
                Tn::TargetsListRequest { .. } => "TentaNasTargetsListRequest",
                Tn::TargetsListResponse { .. } => "TentaNasTargetsListResponse",
                Tn::TargetGetRequest { .. } => "TentaNasTargetGetRequest",
                Tn::TargetGetResponse { .. } => "TentaNasTargetGetResponse",
                Tn::TargetCreateRequest { .. } => "TentaNasTargetCreateRequest",
                Tn::TargetUpdateRequest { .. } => "TentaNasTargetUpdateRequest",
                Tn::TargetSessionResetRequest { .. } => "TentaNasTargetSessionResetRequest",
                Tn::TargetOpenRequest { .. } => "TentaNasTargetOpenRequest",
                Tn::TargetDeleteRequest { .. } => "TentaNasTargetDeleteRequest",
                // Added for the TentaNAS session: `variant_name_of` matches
                // their payload EXHAUSTIVELY, so a variant of theirs does not
                // build until it has an arm here. Their claim file records the
                // dependency; the registration entry is theirs to add in
                // `dispatch/tentanas.rs`, and without it the family answers
                // NotImplemented on the wire while every unit test stays green.
                Tn::ElasticCapabilitiesRequest {} => "TentaNasElasticCapabilitiesRequest",
                Tn::ElasticCapabilitiesResponse { .. } => "TentaNasElasticCapabilitiesResponse",
                Tn::ElasticArrayPlanRequest { .. } => "TentaNasElasticArrayPlanRequest",
                Tn::ElasticArrayPlanResponse { .. } => "TentaNasElasticArrayPlanResponse",
                Tn::ElasticArrayCreateRequest { .. } => "TentaNasElasticArrayCreateRequest",
                Tn::ElasticArrayImportScanRequest { .. } => "TentaNasElasticArrayImportScanRequest",
                Tn::ElasticArrayImportScanResponse { .. } => "TentaNasElasticArrayImportScanResponse",
                Tn::ElasticArrayImportRequest { .. } => "TentaNasElasticArrayImportRequest",
                Tn::ElasticArraysListRequest {} => "TentaNasElasticArraysListRequest",
                Tn::ElasticArraysListResponse { .. } => "TentaNasElasticArraysListResponse",
                Tn::ElasticArrayGetRequest { .. } => "TentaNasElasticArrayGetRequest",
                Tn::ElasticArrayGetResponse { .. } => "TentaNasElasticArrayGetResponse",
                Tn::ElasticArrayRestoreRequest { .. } => "TentaNasElasticArrayRestoreRequest",
                Tn::ElasticArraySyncRequest { .. } => "TentaNasElasticArraySyncRequest",
                Tn::ElasticArrayScrubRequest { .. } => "TentaNasElasticArrayScrubRequest",
                Tn::ElasticArrayFixRequest { .. } => "TentaNasElasticArrayFixRequest",
                Tn::ElasticArrayAddDiskRequest { .. } => "TentaNasElasticArrayAddDiskRequest",
                Tn::ElasticArrayAddDiskAbortRequest { .. } => "TentaNasElasticArrayAddDiskAbortRequest",
                Tn::ElasticArrayReplaceDiskRequest { .. } => "TentaNasElasticArrayReplaceDiskRequest",
                Tn::ElasticArrayDestroyRequest { .. } => "TentaNasElasticArrayDestroyRequest",
                Tn::ElasticArrayMoverRequest { .. } => "TentaNasElasticArrayMoverRequest",
                Tn::ElasticMoverScheduleSetRequest { .. } => {
                    "TentaNasElasticMoverScheduleSetRequest"
                }
                Tn::ElasticSyncScheduleSetRequest { .. } => "TentaNasElasticSyncScheduleSetRequest",
                Tn::ElasticScrubScheduleSetRequest { .. } => {
                    "TentaNasElasticScrubScheduleSetRequest"
                }
                Tn::ElasticFolderCacheSetRequest { .. } => {
                    "TentaNasElasticFolderCacheSetRequest"
                }
                Tn::SharingStopRequest {} => "TentaNasSharingStopRequest",
            }
        }
        MessageBody::TentaVmBody(p) => {
            use tentaflow_protocol::tentavm::TentaVmPayload as Tv;
            match p {
                Tv::SummaryRequest { .. } => "TentaVmSummaryRequest",
                Tv::SummaryResponse { .. } => "TentaVmSummaryResponse",
                Tv::HostsListRequest { .. } => "TentaVmHostsListRequest",
                Tv::HostsListResponse { .. } => "TentaVmHostsListResponse",
                Tv::HostGetRequest { .. } => "TentaVmHostGetRequest",
                Tv::HostGetResponse { .. } => "TentaVmHostGetResponse",
                Tv::HostProbeRequest { .. } => "TentaVmHostProbeRequest",
                Tv::HostProbeResponse { .. } => "TentaVmHostProbeResponse",
                Tv::JobsListRequest { .. } => "TentaVmJobsListRequest",
                Tv::JobsListResponse { .. } => "TentaVmJobsListResponse",
                Tv::JobGetRequest { .. } => "TentaVmJobGetRequest",
                Tv::JobGetResponse { .. } => "TentaVmJobGetResponse",
                Tv::HostGrantsListRequest { .. } => "TentaVmHostGrantsListRequest",
                Tv::HostGrantsListResponse { .. } => "TentaVmHostGrantsListResponse",
                Tv::HostGrantsSetRequest { .. } => "TentaVmHostGrantsSetRequest",
                Tv::SettingsGetRequest { .. } => "TentaVmSettingsGetRequest",
                Tv::SettingsGetResponse { .. } => "TentaVmSettingsGetResponse",
                Tv::SettingsSetRequest { .. } => "TentaVmSettingsSetRequest",
                Tv::JobCancelRequest { .. } => "TentaVmJobCancelRequest",
                Tv::InboxSnoozeRequest { .. } => "TentaVmInboxSnoozeRequest",
                Tv::AccessRequestFileRequest { .. } => "TentaVmAccessRequestFileRequest",
                Tv::AccessRequestDecideRequest { .. } => "TentaVmAccessRequestDecideRequest",
            }
        }
        MessageBody::TentaQuantBody(p) => {
            use tentaflow_protocol::tentaquant::TentaQuantPayload as Tq;
            match p {
                Tq::LabListRequest {} => "TentaQuantLabListRequest",
                Tq::LabListResponse { .. } => "TentaQuantLabListResponse",
                Tq::LabOverviewRequest { .. } => "TentaQuantLabOverviewRequest",
                Tq::LabOverviewResponse { .. } => "TentaQuantLabOverviewResponse",
                Tq::LabPeopleRequest { .. } => "TentaQuantLabPeopleRequest",
                Tq::LabPeopleResponse { .. } => "TentaQuantLabPeopleResponse",
                Tq::SettingsGetRequest { .. } => "TentaQuantSettingsGetRequest",
                Tq::SettingsSetRequest { .. } => "TentaQuantSettingsSetRequest",
                Tq::SettingsResponse { .. } => "TentaQuantSettingsResponse",
                Tq::ProjectListRequest { .. } => "TentaQuantProjectListRequest",
                Tq::ProjectListResponse { .. } => "TentaQuantProjectListResponse",
                Tq::ProjectGetRequest { .. } => "TentaQuantProjectGetRequest",
                Tq::ProjectGetResponse { .. } => "TentaQuantProjectGetResponse",
                Tq::ProjectCreateRequest { .. } => "TentaQuantProjectCreateRequest",
                Tq::ProjectUpdateRequest { .. } => "TentaQuantProjectUpdateRequest",
                Tq::ProjectArchiveRequest { .. } => "TentaQuantProjectArchiveRequest",
                Tq::ProjectTransferRequest { .. } => "TentaQuantProjectTransferRequest",
                Tq::ProjectResponse { .. } => "TentaQuantProjectResponse",
                Tq::ProjectDeleteRequest { .. } => "TentaQuantProjectDeleteRequest",
                Tq::ProjectDeleteResponse { .. } => "TentaQuantProjectDeleteResponse",
                Tq::ProjectShareSetRequest { .. } => "TentaQuantProjectShareSetRequest",
                Tq::ProjectShareRemoveRequest { .. } => "TentaQuantProjectShareRemoveRequest",
                Tq::ProjectSharesResponse { .. } => "TentaQuantProjectSharesResponse",
                Tq::FileUploadChunkRequest { .. } => "TentaQuantFileUploadChunkRequest",
                Tq::FileUploadChunkResponse { .. } => "TentaQuantFileUploadChunkResponse",
                Tq::FileListRequest { .. } => "TentaQuantFileListRequest",
                Tq::FileListResponse { .. } => "TentaQuantFileListResponse",
                Tq::FileDeleteRequest { .. } => "TentaQuantFileDeleteRequest",
                Tq::FileDeleteResponse { .. } => "TentaQuantFileDeleteResponse",
                Tq::NotebookListRequest { .. } => "TentaQuantNotebookListRequest",
                Tq::NotebookListResponse { .. } => "TentaQuantNotebookListResponse",
                Tq::NotebookCreateRequest { .. } => "TentaQuantNotebookCreateRequest",
                Tq::NotebookGetRequest { .. } => "TentaQuantNotebookGetRequest",
                Tq::NotebookGetResponse { .. } => "TentaQuantNotebookGetResponse",
                Tq::NotebookSaveRequest { .. } => "TentaQuantNotebookSaveRequest",
                Tq::NotebookResponse { .. } => "TentaQuantNotebookResponse",
                Tq::NotebookVersionsRequest { .. } => "TentaQuantNotebookVersionsRequest",
                Tq::NotebookVersionsResponse { .. } => "TentaQuantNotebookVersionsResponse",
                Tq::PeopleCandidatesRequest { .. } => "TentaQuantPeopleCandidatesRequest",
                Tq::PeopleCandidatesResponse { .. } => "TentaQuantPeopleCandidatesResponse",
                Tq::CircuitValidateRequest { .. } => "TentaQuantCircuitValidateRequest",
                Tq::CircuitValidateResponse { .. } => "TentaQuantCircuitValidateResponse",
                Tq::CircuitSimulateRequest { .. } => "TentaQuantCircuitSimulateRequest",
                Tq::CircuitExportRequest { .. } => "TentaQuantCircuitExportRequest",
                Tq::CircuitExportResponse { .. } => "TentaQuantCircuitExportResponse",
                Tq::RunListRequest { .. } => "TentaQuantRunListRequest",
                Tq::RunListResponse { .. } => "TentaQuantRunListResponse",
                Tq::RunGetRequest { .. } => "TentaQuantRunGetRequest",
                Tq::RunResponse { .. } => "TentaQuantRunResponse",
                Tq::RunCancelRequest { .. } => "TentaQuantRunCancelRequest",
                Tq::RunPinRequest { .. } => "TentaQuantRunPinRequest",
                Tq::RunArtifactRequest { .. } => "TentaQuantRunArtifactRequest",
                Tq::RunArtifactResponse { .. } => "TentaQuantRunArtifactResponse",
                Tq::RunSubscribeRequest { .. } => "TentaQuantRunSubscribeRequest",
                Tq::RunEventChunk { .. } => "TentaQuantRunEventChunk",
                Tq::RunStreamEnd { .. } => "TentaQuantRunStreamEnd",
                Tq::RunKeyframesRequest { .. } => "TentaQuantRunKeyframesRequest",
                Tq::RunKeyframesResponse { .. } => "TentaQuantRunKeyframesResponse",
                Tq::TargetListRequest { .. } => "TentaQuantTargetListRequest",
                Tq::TargetListResponse { .. } => "TentaQuantTargetListResponse",
                Tq::TargetResolveRequest { .. } => "TentaQuantTargetResolveRequest",
                Tq::TargetResolveResponse { .. } => "TentaQuantTargetResolveResponse",
                Tq::RunCompareRequest { .. } => "TentaQuantRunCompareRequest",
                Tq::RunCompareResponse { .. } => "TentaQuantRunCompareResponse",
                Tq::RunExportRequest { .. } => "TentaQuantRunExportRequest",
                Tq::RunExportResponse { .. } => "TentaQuantRunExportResponse",
                Tq::RunStateQueryRequest { .. } => "TentaQuantRunStateQueryRequest",
                Tq::RunStateQueryResponse { .. } => "TentaQuantRunStateQueryResponse",
                Tq::KataListRequest { .. } => "TentaQuantKataListRequest",
                Tq::KataListResponse { .. } => "TentaQuantKataListResponse",
                Tq::KataGetRequest { .. } => "TentaQuantKataGetRequest",
                Tq::KataGetResponse { .. } => "TentaQuantKataGetResponse",
                Tq::KataSubmitRequest { .. } => "TentaQuantKataSubmitRequest",
                Tq::KataSubmitResponse { .. } => "TentaQuantKataSubmitResponse",
                Tq::KataRankingRequest { .. } => "TentaQuantKataRankingRequest",
                Tq::KataRankingResponse { .. } => "TentaQuantKataRankingResponse",
                Tq::ExampleListRequest { .. } => "TentaQuantExampleListRequest",
                Tq::ExampleListResponse { .. } => "TentaQuantExampleListResponse",
                Tq::ExampleGetRequest { .. } => "TentaQuantExampleGetRequest",
                Tq::ExampleGetResponse { .. } => "TentaQuantExampleGetResponse",
                Tq::ExampleForkRequest { .. } => "TentaQuantExampleForkRequest",
                Tq::ExampleForkResponse { .. } => "TentaQuantExampleForkResponse",
            }
        }
        // Family prefix + the variant's own name, verbatim - the browser
        // decoder builds the same string by concatenation
        // (`decode_provider_account_payload`), so a variant has ONE name on
        // both sides even where that repeats the word "Account".
        MessageBody::ProviderAccountBody(p) => {
            use tentaflow_protocol::provider_account::ProviderAccountPayload as Pa;
            match p {
                Pa::AccountListRequest { .. } => "ProviderAccountAccountListRequest",
                Pa::AccountListResponse { .. } => "ProviderAccountAccountListResponse",
                Pa::AccountGetRequest { .. } => "ProviderAccountAccountGetRequest",
                Pa::AccountGetResponse { .. } => "ProviderAccountAccountGetResponse",
                Pa::AccountCreateRequest { .. } => "ProviderAccountAccountCreateRequest",
                Pa::AccountCreateResponse { .. } => "ProviderAccountAccountCreateResponse",
                Pa::AccountUpdateRequest { .. } => "ProviderAccountAccountUpdateRequest",
                Pa::AccountDeleteRequest { .. } => "ProviderAccountAccountDeleteRequest",
                Pa::CredentialSetRequest { .. } => "ProviderAccountCredentialSetRequest",
                Pa::CredentialClearRequest { .. } => "ProviderAccountCredentialClearRequest",
                Pa::LoginStartRequest { .. } => "ProviderAccountLoginStartRequest",
                Pa::LoginStartResponse { .. } => "ProviderAccountLoginStartResponse",
                Pa::LoginInputRequest { .. } => "ProviderAccountLoginInputRequest",
                Pa::LoginStatusRequest { .. } => "ProviderAccountLoginStatusRequest",
                Pa::LoginStatusResponse { .. } => "ProviderAccountLoginStatusResponse",
                Pa::LoginCancelRequest { .. } => "ProviderAccountLoginCancelRequest",
                Pa::GrantsSetRequest { .. } => "ProviderAccountGrantsSetRequest",
                Pa::GrantsSetResponse { .. } => "ProviderAccountGrantsSetResponse",
                Pa::SessionListRequest { .. } => "ProviderAccountSessionListRequest",
                Pa::SessionListResponse { .. } => "ProviderAccountSessionListResponse",
                Pa::SessionRevokeRequest { .. } => "ProviderAccountSessionRevokeRequest",
                Pa::MyAccountListRequest { .. } => "ProviderAccountMyAccountListRequest",
                Pa::MyAccountListResponse { .. } => "ProviderAccountMyAccountListResponse",
                Pa::RuntimeListRequest {} => "ProviderAccountRuntimeListRequest",
                Pa::RuntimeListResponse { .. } => "ProviderAccountRuntimeListResponse",
                Pa::RuntimeSetReceivesAccountsRequest { .. } => {
                    "ProviderAccountRuntimeSetReceivesAccountsRequest"
                }
                Pa::RuntimeInstallRequest { .. } => "ProviderAccountRuntimeInstallRequest",
                Pa::RuntimeUninstallRequest { .. } => "ProviderAccountRuntimeUninstallRequest",
                Pa::RuntimeStatusResponse { .. } => "ProviderAccountRuntimeStatusResponse",
                Pa::AccountOpAck { .. } => "ProviderAccountAccountOpAck",
            }
        }
        MessageBody::ProcessBody(p) => {
            use tentaflow_protocol::processes::ProcessPayload as P;
            match p {
                P::OptionsRequest { .. } => "ProcessOptionsRequest",
                P::OptionsResponse { .. } => "ProcessOptionsResponse",
                P::DefinitionListRequest { .. } => "ProcessDefinitionListRequest",
                P::DefinitionListResponse { .. } => "ProcessDefinitionListResponse",
                P::DefinitionGetRequest { .. } => "ProcessDefinitionGetRequest",
                P::DefinitionGetResponse { .. } => "ProcessDefinitionGetResponse",
                P::DefinitionSaveRequest { .. } => "ProcessDefinitionSaveRequest",
                P::DefinitionSaveResponse { .. } => "ProcessDefinitionSaveResponse",
                P::DefinitionPublishRequest { .. } => "ProcessDefinitionPublishRequest",
                P::DefinitionPublishResponse { .. } => "ProcessDefinitionPublishResponse",
                P::DefinitionArchiveRequest { .. } => "ProcessDefinitionArchiveRequest",
                P::DefinitionArchiveResponse { .. } => "ProcessDefinitionArchiveResponse",
                P::VersionListRequest { .. } => "ProcessVersionListRequest",
                P::VersionListResponse { .. } => "ProcessVersionListResponse",
                P::VersionGetRequest { .. } => "ProcessVersionGetRequest",
                P::VersionGetResponse { .. } => "ProcessVersionGetResponse",
                P::XmlImportRequest { .. } => "ProcessXmlImportRequest",
                P::XmlImportResponse { .. } => "ProcessXmlImportResponse",
                P::XmlExportRequest { .. } => "ProcessXmlExportRequest",
                P::XmlExportResponse { .. } => "ProcessXmlExportResponse",
                P::InstanceStartRequest { .. } => "ProcessInstanceStartRequest",
                P::InstanceStartResponse { .. } => "ProcessInstanceStartResponse",
                P::InstanceListRequest { .. } => "ProcessInstanceListRequest",
                P::InstanceListResponse { .. } => "ProcessInstanceListResponse",
                P::InstanceGetRequest { .. } => "ProcessInstanceGetRequest",
                P::InstanceGetResponse { .. } => "ProcessInstanceGetResponse",
                P::UserTaskGetRequest { .. } => "ProcessUserTaskGetRequest",
                P::UserTaskGetResponse { .. } => "ProcessUserTaskGetResponse",
                P::UserTaskCompleteRequest { .. } => "ProcessUserTaskCompleteRequest",
                P::UserTaskCompleteResponse { .. } => "ProcessUserTaskCompleteResponse",
                P::ManualTaskAcknowledgeRequest { .. } => "ProcessManualTaskAcknowledgeRequest",
                P::ManualTaskAcknowledgeResponse { .. } => "ProcessManualTaskAcknowledgeResponse",
                P::InstanceCancelRequest { .. } => "ProcessInstanceCancelRequest",
                P::InstanceCancelResponse { .. } => "ProcessInstanceCancelResponse",
                P::JobRetryRequest { .. } => "ProcessJobRetryRequest",
                P::JobRetryResponse { .. } => "ProcessJobRetryResponse",
                P::HistoryRequest { .. } => "ProcessHistoryRequest",
                P::HistoryResponse { .. } => "ProcessHistoryResponse",
                P::MessageSendRequest { .. } => "ProcessMessageSendRequest",
                P::MessageSendResponse { .. } => "ProcessMessageSendResponse",
                P::MessageGetRequest { .. } => "ProcessMessageGetRequest",
                P::MessageGetResponse { .. } => "ProcessMessageGetResponse",
                P::MessageListRequest { .. } => "ProcessMessageListRequest",
                P::MessageListResponse { .. } => "ProcessMessageListResponse",
                P::MessageResolveRequest { .. } => "ProcessMessageResolveRequest",
                P::MessageResolveResponse { .. } => "ProcessMessageResolveResponse",
                P::MessageCancelRequest { .. } => "ProcessMessageCancelRequest",
                P::MessageCancelResponse { .. } => "ProcessMessageCancelResponse",
                P::ScopeGetRequest { .. } => "ProcessScopeGetRequest",
                P::ScopeGetResponse { .. } => "ProcessScopeGetResponse",
                P::InstanceTokensGetRequest { .. } => "ProcessInstanceTokensGetRequest",
                P::InstanceTokensGetResponse { .. } => "ProcessInstanceTokensGetResponse",
                P::InstanceModelGetRequest { .. } => "ProcessInstanceModelGetRequest",
                P::InstanceModelGetResponse { .. } => "ProcessInstanceModelGetResponse",
                P::SimulationStartRequest { .. } => "ProcessSimulationStartRequest",
                P::SimulationStartResponse { .. } => "ProcessSimulationStartResponse",
                P::SimulationViewRequest { .. } => "ProcessSimulationViewRequest",
                P::SimulationViewResponse { .. } => "ProcessSimulationViewResponse",
                P::SimulationAdvanceRequest { .. } => "ProcessSimulationAdvanceRequest",
                P::SimulationAdvanceResponse { .. } => "ProcessSimulationAdvanceResponse",
                P::SimulationUserTaskCompleteRequest { .. } => {
                    "ProcessSimulationUserTaskCompleteRequest"
                }
                P::SimulationUserTaskCompleteResponse { .. } => {
                    "ProcessSimulationUserTaskCompleteResponse"
                }
                P::SimulationManualTaskAcknowledgeRequest { .. } => {
                    "ProcessSimulationManualTaskAcknowledgeRequest"
                }
                P::SimulationManualTaskAcknowledgeResponse { .. } => {
                    "ProcessSimulationManualTaskAcknowledgeResponse"
                }
                P::SimulationReleaseRequest { .. } => "ProcessSimulationReleaseRequest",
                P::SimulationReleaseResponse { .. } => "ProcessSimulationReleaseResponse",
                P::SimulationServiceResolveRequest { .. } => {
                    "ProcessSimulationServiceResolveRequest"
                }
                P::SimulationServiceResolveResponse { .. } => {
                    "ProcessSimulationServiceResolveResponse"
                }
                P::SimulationMessageSendRequest { .. } => "ProcessSimulationMessageSendRequest",
                P::SimulationMessageSendResponse { .. } => "ProcessSimulationMessageSendResponse",
            }
        }
        MessageBody::MapBody(p) => {
            use tentaflow_protocol::map::MapPayload as M;
            match p {
                M::SiteListRequest {} => "MapSiteListRequest",
                M::SiteListResponse { .. } => "MapSiteListResponse",
                M::SiteUpsertRequest { .. } => "MapSiteUpsertRequest",
                M::SiteDeleteRequest { .. } => "MapSiteDeleteRequest",
                M::SiteResponse { .. } => "MapSiteResponse",
                M::SceneListRequest { .. } => "MapSceneListRequest",
                M::SceneListResponse { .. } => "MapSceneListResponse",
                M::SceneUpsertRequest { .. } => "MapSceneUpsertRequest",
                M::SceneDeleteRequest { .. } => "MapSceneDeleteRequest",
                M::SceneResponse { .. } => "MapSceneResponse",
                M::SceneSetOwnerRequest { .. } => "MapSceneSetOwnerRequest",
                M::SceneGeoAnchorSetRequest { .. } => "MapSceneGeoAnchorSetRequest",
                M::DeviceListRequest { .. } => "MapDeviceListRequest",
                M::DeviceListResponse { .. } => "MapDeviceListResponse",
                M::DeviceAssignRequest { .. } => "MapDeviceAssignRequest",
                M::DeviceUnassignRequest { .. } => "MapDeviceUnassignRequest",
                M::DeviceResponse { .. } => "MapDeviceResponse",
            }
        }
        MessageBody::OrgStructureBody(p) => {
            use tentaflow_protocol::org_structure::OrgStructurePayload as O;
            match p {
                O::StructureRequest { .. } => "OrgStructureStructureRequest",
                O::ReportsChainRequest { .. } => "OrgStructureReportsChainRequest",
                O::SubordinatesRequest { .. } => "OrgStructureSubordinatesRequest",
                O::ManagerRequest { .. } => "OrgStructureManagerRequest",
                O::AssignmentRequest { .. } => "OrgStructureAssignmentRequest",
                O::IntegrityReportRequest { .. } => "OrgStructureIntegrityReportRequest",
                O::UnitTypeCreateRequest { .. } => "OrgStructureUnitTypeCreateRequest",
                O::UnitTypeUpdateRequest { .. } => "OrgStructureUnitTypeUpdateRequest",
                O::UnitTypeDeleteRequest { .. } => "OrgStructureUnitTypeDeleteRequest",
                O::UnitCreateRequest { .. } => "OrgStructureUnitCreateRequest",
                O::UnitUpdateRequest { .. } => "OrgStructureUnitUpdateRequest",
                O::UnitMoveRequest { .. } => "OrgStructureUnitMoveRequest",
                O::UnitEndRequest { .. } => "OrgStructureUnitEndRequest",
                O::HeadSetRequest { .. } => "OrgStructureHeadSetRequest",
                O::DeputyHeadsSetRequest { .. } => "OrgStructureDeputyHeadsSetRequest",
                O::PositionCreateRequest { .. } => "OrgStructurePositionCreateRequest",
                O::PositionUpdateRequest { .. } => "OrgStructurePositionUpdateRequest",
                O::PositionMoveRequest { .. } => "OrgStructurePositionMoveRequest",
                O::PositionEndRequest { .. } => "OrgStructurePositionEndRequest",
                O::ReportingLineSetRequest { .. } => "OrgStructureReportingLineSetRequest",
                O::ExternalPersonCreateRequest { .. } => "OrgStructureExternalPersonCreateRequest",
                O::AssignRequest { .. } => "OrgStructureAssignRequest",
                O::AssignmentUpdateRequest { .. } => "OrgStructureAssignmentUpdateRequest",
                O::AssignmentEndRequest { .. } => "OrgStructureAssignmentEndRequest",
                O::TimezoneSetRequest { .. } => "OrgStructureTimezoneSetRequest",
                O::RecomputeRequest {} => "OrgStructureRecomputeRequest",
                O::ImportDryRunRequest { .. } => "OrgStructureImportDryRunRequest",
                O::ImportApplyRequest { .. } => "OrgStructureImportApplyRequest",
                O::ExportRequest { .. } => "OrgStructureExportRequest",
                O::ExportErrorsRequest { .. } => "OrgStructureExportErrorsRequest",
                O::StructureResponse { .. } => "OrgStructureStructureResponse",
                O::ReportsChainResponse { .. } => "OrgStructureReportsChainResponse",
                O::SubordinatesResponse { .. } => "OrgStructureSubordinatesResponse",
                O::ManagerResponse { .. } => "OrgStructureManagerResponse",
                O::AssignmentResponse { .. } => "OrgStructureAssignmentResponse",
                O::IntegrityReportResponse { .. } => "OrgStructureIntegrityReportResponse",
                O::RecomputeResponse { .. } => "OrgStructureRecomputeResponse",
                O::WriteResponse { .. } => "OrgStructureWriteResponse",
                O::ImportReportResponse { .. } => "OrgStructureImportReportResponse",
                O::ExportResponse { .. } => "OrgStructureExportResponse",
                O::BatchRequest { .. } => "OrgStructureBatchRequest",
                O::BatchResponse { .. } => "OrgStructureBatchResponse",
                O::CoverRequest { .. } => "OrgStructureCoverRequest",
                O::MemberListRequest { .. } => "OrgStructureMemberListRequest",
                O::MemberListResponse { .. } => "OrgStructureMemberListResponse",
                O::CoverResponse { .. } => "OrgStructureCoverResponse",
                O::AvailabilityRequest { .. } => "OrgStructureAvailabilityRequest",
                O::AvailabilityResponse { .. } => "OrgStructureAvailabilityResponse",
                O::EscalationChainRequest { .. } => "OrgStructureEscalationChainRequest",
                O::EscalationChainResponse { .. } => "OrgStructureEscalationChainResponse",
                O::IsAvailableRequest { .. } => "OrgStructureIsAvailableRequest",
                O::IsAvailableResponse { .. } => "OrgStructureIsAvailableResponse",
                O::CanViewPersonDataRequest { .. } => "OrgStructureCanViewPersonDataRequest",
                O::CanViewPersonDataResponse { .. } => "OrgStructureCanViewPersonDataResponse",
                O::VisibilityRequest { .. } => "OrgStructureVisibilityRequest",
                O::VisibilityResponse { .. } => "OrgStructureVisibilityResponse",
                O::WhoSeesRequest { .. } => "OrgStructureWhoSeesRequest",
                O::WhoSeesResponse { .. } => "OrgStructureWhoSeesResponse",
                O::DeputySetRequest { .. } => "OrgStructureDeputySetRequest",
                O::DeputyUpdateRequest { .. } => "OrgStructureDeputyUpdateRequest",
                O::DeputyEndRequest { .. } => "OrgStructureDeputyEndRequest",
                O::AbsenceAddRequest { .. } => "OrgStructureAbsenceAddRequest",
                O::AbsenceUpdateRequest { .. } => "OrgStructureAbsenceUpdateRequest",
                O::AbsenceDeleteRequest { .. } => "OrgStructureAbsenceDeleteRequest",
                O::HistoryListRequest { .. } => "OrgStructureHistoryListRequest",
                O::HistoryListResponse { .. } => "OrgStructureHistoryListResponse",
                O::HistoryDiffRequest { .. } => "OrgStructureHistoryDiffRequest",
                O::HistoryDiffResponse { .. } => "OrgStructureHistoryDiffResponse",
                O::ChangeSetListRequest { .. } => "OrgStructureChangeSetListRequest",
                O::ChangeSetListResponse { .. } => "OrgStructureChangeSetListResponse",
                O::ChangeSetGetRequest { .. } => "OrgStructureChangeSetGetRequest",
                O::ChangeSetSaveRequest { .. } => "OrgStructureChangeSetSaveRequest",
                O::ChangeSetSubmitRequest { .. } => "OrgStructureChangeSetSubmitRequest",
                O::ChangeSetApproveRequest { .. } => "OrgStructureChangeSetApproveRequest",
                O::ChangeSetWithdrawRequest { .. } => "OrgStructureChangeSetWithdrawRequest",
                O::ChangeSetPreviewRequest { .. } => "OrgStructureChangeSetPreviewRequest",
                O::ChangeSetResponse { .. } => "OrgStructureChangeSetResponse",
                O::ChangeSetPreviewResponse { .. } => "OrgStructureChangeSetPreviewResponse",
                O::HandoverListRequest { .. } => "OrgStructureHandoverListRequest",
                O::HandoverListResponse { .. } => "OrgStructureHandoverListResponse",
                O::HandoverApplyRequest { .. } => "OrgStructureHandoverApplyRequest",
                O::HandoverApplyResponse { .. } => "OrgStructureHandoverApplyResponse",
                O::HandoverRetryRequest { .. } => "OrgStructureHandoverRetryRequest",
                O::HandoverPendingRequest { .. } => "OrgStructureHandoverPendingRequest",
                O::HandoverPendingResponse { .. } => "OrgStructureHandoverPendingResponse",
                O::HandoverRecordsRequest { .. } => "OrgStructureHandoverRecordsRequest",
                O::HandoverRecordsResponse { .. } => "OrgStructureHandoverRecordsResponse",
            }
        }
        MessageBody::RobotCloudBody(p) => {
            use tentaflow_protocol::robot_cloud::RobotCloudPayload as Rc;
            match p {
                Rc::DevicesRequest { .. } => "RobotCloudDevicesRequest",
                Rc::DevicesResponse { .. } => "RobotCloudDevicesResponse",
            }
        }
        MessageBody::SlaBody(p) => {
            use tentaflow_protocol::sla::SlaPayload as S;
            match p {
                S::PolicyListRequest { .. } => "SlaPolicyListRequest",
                S::PolicyListResponse { .. } => "SlaPolicyListResponse",
                S::PolicyGetRequest { .. } => "SlaPolicyGetRequest",
                S::PolicyGetResponse { .. } => "SlaPolicyGetResponse",
                S::PolicyUpsertRequest { .. } => "SlaPolicyUpsertRequest",
                S::PolicyUpsertResponse { .. } => "SlaPolicyUpsertResponse",
                S::PolicyDeleteRequest { .. } => "SlaPolicyDeleteRequest",
                S::PolicyDeleteResponse { .. } => "SlaPolicyDeleteResponse",
                S::AssignRequest { .. } => "SlaAssignRequest",
                S::AssignResponse { .. } => "SlaAssignResponse",
                S::UnassignRequest { .. } => "SlaUnassignRequest",
                S::UnassignResponse { .. } => "SlaUnassignResponse",
                S::StatusRequest { .. } => "SlaStatusRequest",
                S::StatusResponse { .. } => "SlaStatusResponse",
                S::BreachListRequest { .. } => "SlaBreachListRequest",
                S::BreachListResponse { .. } => "SlaBreachListResponse",
            }
        }
    }
}

// =============================================================================
// Testy
// =============================================================================

/// A `HandlerContext` for a test that does not care what one is made of.
///
/// It exists because the shape of `HandlerContext` is not a contract other
/// workstreams should have to track. A field added here - `origin` was the
/// last one - breaks every test in the crate that builds the struct by
/// literal, including tests in files owned by another session, and it breaks
/// them in a way that cannot be fixed on their side: with the new field their
/// test does not compile against `HEAD`, without it against the working tree.
/// A test that only wants to say "this frame reaches its handler" should not
/// be able to be broken by a field it never reads.
///
/// `role` and `org` are the two things such a test does tend to care about,
/// so they are parameters; everything else is a value that no gate reads.
#[cfg(test)]
pub(crate) fn test_handler_context(
    state: std::sync::Arc<state::AppState>,
    role: Option<&str>,
    org_context: Option<crate::services::rbac::OrgContext>,
) -> HandlerContext {
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: [7u8; 16],
            role: role.map(str::to_string),
        },
        correlation_id: 1,
        connection_id: 1,
        resume_secret: None,
        state,
        origin: RequestOrigin::Local,
        org_context,
    }
}

#[cfg(test)]
mod wire_name_guard {
    //! What a frame is CALLED, and whether anything answers to that name.
    //!
    //! `variant_name_of` above is the only place in the crate that knows the
    //! name a frame carries, and `dispatch()` looks a handler up by exactly
    //! that name. Everything between those two facts is unguarded by the
    //! compiler: a name nothing registers, a name shaped so that no registry
    //! is ever asked, two arms answering to one name - all three compile
    //! silently and all three end as `NotImplemented` for a real caller.
    //!
    //! This lives beside `variant_name_of` rather than in an application's
    //! file because it covers the WHOLE fleet - 663 request names across every
    //! family. It used to live in `dispatch/tentanas.rs`; the sessions that
    //! own the two applications agreed to move it here, where the function it
    //! reads also lives.
    //!
    //! Written by the TentaNas session, repaired and extended by the TentaVM
    //! session; the history is in `/mnt/d/repos/TentaVM/impl-reviews/14-*`.

    /// The body of `variant_name_of`, as text, read at test time.
    ///
    /// Anchored on `fn variant_name_of(` WITH the parenthesis: without it the
    /// pattern is also a prefix of `variant_name_of_body`, this very helper, and
    /// the extractor works only as long as the production function happens to
    /// stand earlier in the file. Move the test module up, or write the bare
    /// name in a doc comment above it, and `find` lands on the wrong function.
    ///
    /// The two assertions below are the ones that matter, and they are here
    /// rather than in each test on purpose: a body that came out wrong makes
    /// every consumer green - "found no problems" and "checked nothing" are
    /// indistinguishable from a caller's side. One check at the source covers
    /// all three.
    fn variant_name_of_body() -> &'static str {
        const SRC: &str = include_str!("mod.rs");
        let start = SRC
            .find("fn variant_name_of(")
            .expect("variant_name_of lives in this file");
        let end = SRC[start..]
            .find("\n}\n")
            .map(|offset| start + offset)
            .expect("variant_name_of ends at a top-level brace");
        let body = &SRC[start..end];
        assert!(
            body.contains("MessageBody::TentaNasBody") && body.contains("MessageBody::TentaVmBody"),
            "the extracted body is not `variant_name_of` - it is {} bytes and misses \
             families that certainly live in it",
            body.len()
        );
        assert!(
            body.len() > 50_000,
            "the extracted body is only {} bytes; `variant_name_of` is far larger, so the \
             anchor or the terminator matched something else",
            body.len()
        );
        body
    }

    /// Every string literal in that body, in order of appearance.
    fn emitted_names() -> Vec<&'static str> {
        let mut names = Vec::new();
        for (index, chunk) in variant_name_of_body().split('"').enumerate() {
            // Odd chunks are what stood between a pair of quotes.
            if index % 2 == 1 && chunk.chars().all(|c| c.is_alphanumeric() || c == '_') {
                names.push(chunk);
            }
        }
        names
    }

    /// Names declared on the wire that no handler anywhere implements. Each one
    /// is a wire shape somebody added and nobody built - checked by grep, not
    /// assumed - and NOT a registration anybody forgot.
    const UNIMPLEMENTED_ON_THE_WIRE: &[&str] =
        &["MeetingWakeWordRequest", "ContainerLogStreamRequest"];

    /// Every request name this node can utter must reach a handler.
    ///
    /// A frame reaches one through ONE OF TWO registries: `ws_binary` asks
    /// `subscription::find_stream_handler` first and only then falls through to
    /// `dispatch()`. Asking a single registry reported sixteen healthy
    /// streaming variants as unreachable.
    #[test]
    fn every_request_name_this_node_can_utter_resolves_to_a_handler() {
        let names: Vec<&str> = emitted_names()
            .into_iter()
            .filter(|name| name.ends_with("Request"))
            .collect();
        assert!(
            names.len() > 600,
            "the scan found {} request names, which cannot be right - if \
             `variant_name_of` was reshaped, reshape this with it",
            names.len()
        );

        let missing: Vec<&str> = names
            .into_iter()
            .filter(|name| !UNIMPLEMENTED_ON_THE_WIRE.contains(name))
            .filter(|name| {
                super::find(name).is_none()
                    && super::subscription::find_stream_handler(name).is_none()
            })
            .collect();
        assert!(
            missing.is_empty(),
            "{} request name(s) this node can utter reach NEITHER registry, so the node \
             answers NotImplemented for them:\n  {}",
            missing.len(),
            missing.join("\n  ")
        );
    }

    /// A request variant has to be NAMED like a request.
    ///
    /// This is the hole the test above cannot see, and it was found by mutating
    /// one arm from `"TentaNasAlertAckRequest"` to `"TentaNasAlertAck"`: the
    /// name stops ending in `Request`, so the filter above drops it before
    /// anything is checked, every test stays green, and the frame arrives under
    /// a name nothing registers. The reverse direction is NOT asserted - 155
    /// arms legitimately map `XxxRequestBody` to `XxxRequest`.
    #[test]
    fn a_request_variant_is_named_like_one() {
        let body = variant_name_of_body();
        // Split on the arrow: the variant is the last identifier of the piece
        // BEFORE an arrow, the emitted name is the first string literal of the
        // piece AFTER it. Anything cleverer (searching the body for a slice of
        // itself, say) finds the first match rather than this one, which is how
        // the first version of this test passed the very mutation it exists to
        // catch.
        let pieces: Vec<&str> = body.split("=>").collect();
        assert!(
            pieces.len() > 600,
            "the scan found {} arms, which cannot be right",
            pieces.len()
        );
        let mut wrong: Vec<String> = Vec::new();
        for pair in pieces.windows(2) {
            let variant: String = pair[0]
                .chars()
                .rev()
                .skip_while(|c| !(c.is_alphanumeric() || *c == '_'))
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect();
            let Some(name) = pair[1].split('"').nth(1) else {
                continue;
            };
            if variant.ends_with("Request") && !name.ends_with("Request") {
                wrong.push(format!("{variant} => \"{name}\""));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} request variant(s) emit a name that does not end in `Request`, so every \
             guard that filters on the suffix looks past them:\n  {}",
            wrong.len(),
            wrong.join("\n  ")
        );
    }

    /// Two arms may not answer to one name.
    ///
    /// They compile without a word and one silently shadows the other in the
    /// registry lookup - the same class as the test above, and with 663 names
    /// a hand-made collision is a matter of time.
    #[test]
    fn no_two_arms_emit_the_same_name() {
        let names = emitted_names();
        assert!(
            names.len() > 600,
            "the scan found {} names, which cannot be right - zero duplicates among zero \
             names is not a result",
            names.len()
        );
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for name in &names {
            *seen.entry(name).or_default() += 1;
        }
        let mut duplicates: Vec<String> = seen
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(name, count)| format!("{name} ×{count}"))
            .collect();
        duplicates.sort();
        assert!(
            duplicates.is_empty(),
            "{} wire name(s) are emitted by more than one arm:\n  {}",
            duplicates.len(),
            duplicates.join("\n  ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A helper nothing calls is a mechanism nothing calls: it compiles, it
    /// looks like coverage, and the first caller finds out whether it works.
    /// This is that caller - and it is also why `test_handler_context` does
    /// not need `#[allow(dead_code)]`, which would silence the very signal
    /// that says nobody uses it.
    ///
    /// RESTORED 2026-09-06 from commit 4decd2e6d. The phase-0 commit ceb35ca6e
    /// dropped it while KEEPING `test_handler_context` itself - the worse half
    /// of the two, because a helper without its guard still compiles and still
    /// looks like coverage. Nothing reported the loss: it surfaced only from
    /// comparing the test COUNT of `dispatch::tests` before and after (125 vs
    /// 124). A deleted test never fails.
    #[test]
    fn test_handler_context_builds_a_local_session_with_the_role_it_was_given() {
        let ctx = test_handler_context(state::AppState::for_test(), Some("admin"), None);

        assert!(
            ctx.origin.is_local(),
            "a context built for a test stands in for a session on this node"
        );
        match &ctx.session {
            SessionAuth::UserSession { role, .. } => {
                assert_eq!(role.as_deref(), Some("admin"), "role is passed through");
            }
            other => panic!("expected a user session, got {other:?}"),
        }
        assert!(
            ctx.org_context.is_none(),
            "org context is whatever the caller passed, not a default"
        );
    }

    #[test]
    fn session_auth_kind_anonymous_accepts_all() {
        assert!(SessionAuthKind::Anonymous.session_satisfies(&SessionAuth::Anonymous));
        assert!(
            SessionAuthKind::Anonymous.session_satisfies(&SessionAuth::UserSession {
                user_id: [0u8; 16],
                role: None,
            })
        );
    }

    #[test]
    fn session_auth_kind_admin_requires_role_admin() {
        let kind = SessionAuthKind::Admin;
        // UserSession z role=admin → OK
        assert!(kind.session_satisfies(&SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: Some("admin".to_string()),
        }));
        // UserSession z innym role → reject
        assert!(!kind.session_satisfies(&SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: Some("user".to_string()),
        }));
        // UserSession bez role → reject (Zero Trust default)
        assert!(!kind.session_satisfies(&SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: None,
        }));
        // Inne sesje → reject
        assert!(!kind.session_satisfies(&SessionAuth::Anonymous));
        assert!(!kind.session_satisfies(&SessionAuth::ApiKey {
            key_id: "x".to_string()
        }));
    }

    #[test]
    fn session_auth_kind_user_session_requires_exact_match() {
        let kind = SessionAuthKind::UserSession;
        assert!(kind.session_satisfies(&SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: None
        }));
        assert!(!kind.session_satisfies(&SessionAuth::Anonymous));
        assert!(!kind.session_satisfies(&SessionAuth::ApiKey {
            key_id: "x".to_string()
        }));
        assert!(!kind.session_satisfies(&SessionAuth::MeshTrust {
            node_id: [0u8; 32],
            epoch: 0
        }));
    }

    #[test]
    fn session_auth_kind_apikey_accepts_higher_tiers() {
        let kind = SessionAuthKind::ApiKey;
        assert!(kind.session_satisfies(&SessionAuth::ApiKey {
            key_id: "x".to_string()
        }));
        assert!(kind.session_satisfies(&SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: None
        }));
        assert!(kind.session_satisfies(&SessionAuth::MeshTrust {
            node_id: [0u8; 32],
            epoch: 0
        }));
        assert!(!kind.session_satisfies(&SessionAuth::Anonymous));
    }

    #[test]
    fn session_auth_kind_mesh_trust_requires_exact() {
        let kind = SessionAuthKind::MeshTrust;
        assert!(kind.session_satisfies(&SessionAuth::MeshTrust {
            node_id: [0u8; 32],
            epoch: 0
        }));
        assert!(!kind.session_satisfies(&SessionAuth::Anonymous));
        assert!(!kind.session_satisfies(&SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: None
        }));
    }

    #[tokio::test]
    async fn dispatch_unknown_variant_returns_not_implemented() {
        // Variants are all known by variant_name_of, ale jesli handler nie
        // zarejestrowany w registry (np. Error) zwraca NotImplemented.
        // NOTE: ten test zalezy od tego ze handler dla Error nie istnieje
        // (bo Error to output variant, nie input).
        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: [0u8; 16],
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: state::AppState::for_test(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };
        seed_session_account(&ctx);
        let body = MessageBody::Error(ProtocolError {
            code: ProtocolErrorCode::Internal,
            message: "test".to_string(),
            trace_id: None,
        });
        let (resp, is_err) = dispatch(&body, &ctx).await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::NotImplemented),
            _ => panic!("expected error"),
        }
    }

    /// The 16 bytes these sync tests carry as their session. `dispatch()` turns
    /// them into a `user_accounts` id, so the row has to be derived from the
    /// same constant rather than typed out beside it - two literals that must
    /// agree drift the moment one of them changes.
    const SYNC_SESSION_USER: [u8; 16] = [1u8; 16];

    fn sync_test_ctx(role: &str) -> HandlerContext {
        let state = state::AppState::for_test();
        // `dispatch()` resolves the session's user to a `user_accounts` row and
        // refuses with `AuthRequired: account unavailable` when there is none,
        // before any handler runs. A test that calls a handler directly never
        // meets that step; these go through the real dispatcher, so they do.
        let account_id = uuid::Uuid::from_bytes(SYNC_SESSION_USER).to_string();
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO user_accounts (id, username, password_hash) \
                 VALUES (?1, ?1, 'x')",
                rusqlite::params![account_id],
            )
            .expect("test session account");

        HandlerContext {
            session: SessionAuth::UserSession {
                user_id: SYNC_SESSION_USER,
                role: Some(role.to_string()),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state,
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        }
    }

    fn with_tmp_home<F: FnOnce()>(f: F) {
        let _guard = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", tmp.path());
        // Also pin TENTAFLOW_HOME: tentaflow_home() prefers the repo's live
        // .runtime/ over HOME, so HOME alone would not isolate the test.
        let prev_tf = std::env::var_os("TENTAFLOW_HOME");
        std::env::set_var("TENTAFLOW_HOME", tmp.path());
        f();
        if let Some(p) = prev {
            std::env::set_var("HOME", p);
        } else {
            std::env::remove_var("HOME");
        }
        if let Some(p) = prev_tf {
            std::env::set_var("TENTAFLOW_HOME", p);
        } else {
            std::env::remove_var("TENTAFLOW_HOME");
        }
    }

    fn sync_conflict_capture(addon_id: &str) -> crate::sync::runtime::SqlWriteCapture {
        crate::sync::runtime::SqlWriteCapture {
            capture_id: format!("dispatch-conflict-{addon_id}"),
            org_id: "org-default".to_string(),
            addon_id: addon_id.to_string(),
            table_name: "contacts".to_string(),
            action: crate::sync::runtime::SqlWriteAction::Insert,
            resource_type: "contacts".to_string(),
            resource_id: "1".to_string(),
            query: "INSERT INTO contacts (id, name) VALUES (?1, ?2)".to_string(),
            params: vec![
                serde_json::Value::from(1),
                serde_json::Value::String("Ewa".to_string()),
            ],
            rows_affected: 1,
            last_insert_id: 1,
            actor_user_id: Some("1".to_string()),
            created_at_ms: crate::sync::runtime::now_ms(),
        }
    }

    #[test]
    fn sync_conflict_list_dispatch_returns_rows_for_admin() {
        with_tmp_home(|| {
            let addon_id = "dispatch-conflict-list-test";
            let operation_id = crate::sync::ledger::OperationId::from_hash([0xA1; 32]);
            crate::addon::storage_sql_exec::record_sync_conflict(
                &sync_conflict_capture(addon_id),
                operation_id,
                "node-b",
                &crate::addon::storage_sql_exec::StorageSqlError::SqlConstraint,
            )
            .expect("record conflict");

            let ctx = sync_test_ctx("admin");
            let body = MessageBody::SyncConflictBody(
                tentaflow_protocol::SyncConflictPayload::ListRequest(
                    tentaflow_protocol::SyncConflictsListRequest {
                        org_id: "org-default".to_string(),
                        addon_id: addon_id.to_string(),
                        status: "open".to_string(),
                        limit: 10,
                    },
                ),
            );
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            let (resp, is_err) = runtime.block_on(dispatch(&body, &ctx));

            assert!(!is_err, "dispatch refused: {resp:?}");
            match resp {
                MessageBody::SyncConflictBody(
                    tentaflow_protocol::SyncConflictPayload::ListResponse(response),
                ) => {
                    assert_eq!(response.conflicts.len(), 1);
                    assert_eq!(response.conflicts[0].operation_id, operation_id.to_hex());
                }
                _ => panic!("expected sync conflict list response"),
            }
        });
    }

    #[tokio::test]
    async fn sync_conflict_list_dispatch_rejects_non_admin() {
        let ctx = sync_test_ctx("user");
        let body =
            MessageBody::SyncConflictBody(tentaflow_protocol::SyncConflictPayload::ListRequest(
                tentaflow_protocol::SyncConflictsListRequest {
                    org_id: "org-default".to_string(),
                    addon_id: "contacts".to_string(),
                    status: "open".to_string(),
                    limit: 10,
                },
            ));

        let (resp, is_err) = dispatch(&body, &ctx).await;

        assert!(is_err);
        match resp {
            MessageBody::Error(error) => assert_eq!(error.code, ProtocolErrorCode::PolicyDenied),
            _ => panic!("expected auth error"),
        }
    }

    #[tokio::test]
    async fn sync_conflict_resolve_dispatch_rejects_non_admin() {
        let ctx = sync_test_ctx("user");
        let body =
            MessageBody::SyncConflictBody(tentaflow_protocol::SyncConflictPayload::ResolveRequest(
                tentaflow_protocol::SyncConflictResolveRequest {
                    org_id: "org-default".to_string(),
                    addon_id: "contacts".to_string(),
                    operation_id: crate::sync::ledger::OperationId::from_hash([0xC3; 32]).to_hex(),
                    resolution: tentaflow_protocol::SyncConflictResolution::KeepLocal,
                },
            ));

        let (resp, is_err) = dispatch(&body, &ctx).await;

        assert!(is_err);
        match resp {
            MessageBody::Error(error) => assert_eq!(error.code, ProtocolErrorCode::PolicyDenied),
            _ => panic!("expected auth error"),
        }
    }

    #[tokio::test]
    async fn sync_conflict_list_dispatch_rejects_invalid_scope_and_status() {
        let ctx = sync_test_ctx("admin");
        for (addon_id, status) in [("../contacts", "open"), ("contacts", "everything")] {
            let body = MessageBody::SyncConflictBody(
                tentaflow_protocol::SyncConflictPayload::ListRequest(
                    tentaflow_protocol::SyncConflictsListRequest {
                        org_id: "org-default".to_string(),
                        addon_id: addon_id.to_string(),
                        status: status.to_string(),
                        limit: 10,
                    },
                ),
            );
            let (resp, is_err) = dispatch(&body, &ctx).await;
            assert!(is_err);
            match resp {
                MessageBody::Error(error) => assert_eq!(error.code, ProtocolErrorCode::BadRequest),
                _ => panic!("expected bad request"),
            }
        }
    }

    #[tokio::test]
    async fn sync_conflict_resolve_dispatch_rejects_invalid_operation_id() {
        let ctx = sync_test_ctx("admin");
        let body =
            MessageBody::SyncConflictBody(tentaflow_protocol::SyncConflictPayload::ResolveRequest(
                tentaflow_protocol::SyncConflictResolveRequest {
                    org_id: "org-default".to_string(),
                    addon_id: "contacts".to_string(),
                    operation_id: "not-hex".to_string(),
                    resolution: tentaflow_protocol::SyncConflictResolution::AcceptRemote,
                },
            ));

        let (resp, is_err) = dispatch(&body, &ctx).await;

        assert!(is_err);
        match resp {
            MessageBody::Error(error) => assert_eq!(error.code, ProtocolErrorCode::BadRequest),
            _ => panic!("expected bad request"),
        }
    }

    #[test]
    fn sync_conflict_resolve_dispatch_marks_conflict_for_admin() {
        with_tmp_home(|| {
            // Unique per invocation (mirrors `addon::fs_sandbox::unique_test_addon_id`):
            // `open_addon_db`'s storage lives under the process-wide cached
            // `tentaflow_home()`, so a static addon id can collide with a
            // stale `__tentaflow_sync_conflicts` row left by an earlier run or
            // interfere with a concurrently-running test in the full suite.
            let addon_id =
                crate::addon::fs_sandbox::unique_test_addon_id("dispatch-conflict-resolve-test");
            let addon_id = addon_id.as_str();
            let operation_id = crate::sync::ledger::OperationId::from_hash([0xB2; 32]);
            let db_path = crate::paths::tentaflow_home().join("dispatch-sync-runtime.db");
            let db = crate::db::init(&db_path).expect("test DB init");
            let cipher = std::sync::Arc::new(crate::crypto::SettingsCipher::new(&[0xB2; 32]));
            let security = std::sync::Arc::new(
                crate::mesh::security::MeshSecurity::new(db, cipher.clone())
                    .expect("mesh security"),
            );
            // Retry with backoff on a transient `Fjall(Locked)` instead of
            // failing outright - another test in the binary can be holding
            // the ledger under the shared HOME at the exact instant this
            // test races to open it first (mirrors the retry in
            // `dispatch/environment.rs`'s and `resolver.rs`'s init fixtures).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                match crate::sync::runtime::init(security.db.clone(), security.clone()) {
                    Ok(_) => break,
                    Err(crate::sync::ledger::SyncLedgerError::Fjall(fjall::Error::Locked))
                        if std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    Err(e) => panic!("sync runtime init: {e:?}"),
                }
            }
            crate::addon::storage_sql_exec::record_sync_conflict(
                &sync_conflict_capture(addon_id),
                operation_id,
                "node-b",
                &crate::addon::storage_sql_exec::StorageSqlError::SqlConstraint,
            )
            .expect("record conflict");

            let ctx = sync_test_ctx("admin");
            let body = MessageBody::SyncConflictBody(
                tentaflow_protocol::SyncConflictPayload::ResolveRequest(
                    tentaflow_protocol::SyncConflictResolveRequest {
                        org_id: "org-default".to_string(),
                        addon_id: addon_id.to_string(),
                        operation_id: operation_id.to_hex(),
                        resolution: tentaflow_protocol::SyncConflictResolution::KeepLocal,
                    },
                ),
            );
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            let (resp, is_err) = runtime.block_on(dispatch(&body, &ctx));

            assert!(!is_err, "dispatch refused: {resp:?}");
            match resp {
                MessageBody::SyncConflictBody(
                    tentaflow_protocol::SyncConflictPayload::ResolveResponse(response),
                ) => {
                    assert_eq!(response.operation_id, operation_id.to_hex());
                    assert_eq!(response.status, "ignored");
                    assert_eq!(response.resolution, "keep_local");
                }
                _ => panic!("expected sync conflict resolve response"),
            }
            let conflicts = crate::addon::storage_sql_exec::list_sync_conflicts(
                "org-default",
                addon_id,
                Some("ignored"),
                10,
            )
            .expect("resolved conflicts");
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].operation_id, operation_id.to_hex());
        });
    }

    #[test]
    fn sync_storage_report_dispatch_returns_report_for_admin() {
        with_tmp_home(|| {
            let home = crate::paths::tentaflow_home();
            std::fs::create_dir_all(home.join("data")).expect("data dir");
            std::fs::write(home.join("data/router.db"), vec![1u8; 9]).expect("router db");

            let ctx = sync_test_ctx("admin");
            let body = MessageBody::SyncStorageBody(
                tentaflow_protocol::SyncStoragePayload::ReportRequest(
                    tentaflow_protocol::SyncStorageReportRequest,
                ),
            );
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            let (resp, is_err) = runtime.block_on(dispatch(&body, &ctx));

            assert!(!is_err, "dispatch refused: {resp:?}");
            match resp {
                MessageBody::SyncStorageBody(
                    tentaflow_protocol::SyncStoragePayload::ReportResponse(response),
                ) => {
                    assert_eq!(response.sqlite_bytes, 9);
                    assert_eq!(
                        response.large_blob_block_bytes,
                        crate::sync::storage_monitor::LARGE_BLOB_BLOCK_BYTES
                    );
                    assert!(response.paths.iter().any(|path| path.label == "sqlite"));
                }
                _ => panic!("expected sync storage report response"),
            }
        });
    }

    #[tokio::test]
    async fn sync_storage_report_dispatch_rejects_non_admin() {
        let ctx = sync_test_ctx("user");
        let body =
            MessageBody::SyncStorageBody(tentaflow_protocol::SyncStoragePayload::ReportRequest(
                tentaflow_protocol::SyncStorageReportRequest,
            ));

        let (resp, is_err) = dispatch(&body, &ctx).await;

        assert!(is_err);
        match resp {
            MessageBody::Error(error) => assert_eq!(error.code, ProtocolErrorCode::PolicyDenied),
            _ => panic!("expected auth error"),
        }
    }

    #[test]
    fn registry_contains_addon_lifecycle_handlers() {
        // 13 handlerow lifecycle addonu musi byc zarejestrowane przez inventory.
        for name in [
            "AddonToggleRequest",
            "AddonInstallRequest",
            "AddonUninstallRequest",
            "AddonTeardownPlanRequest",
            "AddonTeardownStatusRequest",
            "AddonDisablePreviewRequest",
            "AddonTeardownArmRequest",
            "AddonTeardownDisarmRequest",
            "AddonConfigGetRequest",
            "AddonConfigSetRequest",
            "AddonLogsRequest",
            "AddonToolsRequest",
            "AddonResourcesGetRequest",
            "AddonResourcesSetRequest",
            "AddonNetworkRulesGetRequest",
            "AddonNetworkRulesSetRequest",
            "AddonReloadRequest",
        ] {
            assert!(find(name).is_some(), "handler {} nie zarejestrowany", name);
        }
    }

    // Bug guard: wszystkie 8 meeting handlers (api/dashboard/handlers_meeting.rs)
    // musi byc widocznych w dispatch registry - inaczej GUI dostaje HandlerNotFound
    // na WSS i ekran meetingow nie dziala. Ten test lapie regresje gdyby ktos
    // przypadkiem wylaczyl feature/module.
    #[test]
    fn registry_contains_meeting_handlers() {
        for name in [
            "MeetingSessionStartRequest",
            "MeetingSessionLeaveRequest",
            "MeetingSessionListRequest",
            "MeetingSessionDetailRequest",
            "MeetingTranscriptsListRequest",
            "MeetingActiveSessionRequest",
            "MeetingSettingsGetRequest",
            "MeetingSettingsUpdateRequest",
            "MeetingSummariesListRequest",
            "MeetingActionItemsListRequest",
            "MeetingActionItemStatusUpdateRequest",
            "MeetingTranscriptExportRequest",
        ] {
            assert!(
                find(name).is_some(),
                "meeting handler {} nie zarejestrowany",
                name
            );
        }
    }

    #[test]
    fn registry_is_populated_with_bootstrap_handlers() {
        let count = handler_count();
        assert!(
            count >= 10,
            "expected at least 10 handlers registered (bootstrap #26 + expanded #36), got {}",
            count
        );
        assert!(find("ModelListRequest").is_some());
        assert!(find("ApiKeyListRequest").is_some());
        assert!(find("AuthLoginRequest").is_some());
        // ChatStreamRequest is registered as STREAMING handler (stream_handlers.rs),
        // not in sync registry - verify via streaming registry instead.
        assert!(subscription::find_stream_handler("ChatStreamRequest").is_some());
        assert!(find("ClusterUpdateRequest").is_some());
    }

    #[tokio::test]
    async fn initial_password_rotation_blocks_actions_and_verifies_current_password() {
        let state = state::AppState::for_test();
        let hash = crate::crypto::hash_password("initial-password").unwrap();
        let id = crate::db::repository::create_user_account(
            &state.db,
            "rotation-user",
            &hash,
            "Rotation",
            "",
        )
        .unwrap();
        state
            .db
            .write()
            .unwrap()
            .execute(
                "UPDATE user_accounts SET must_change_password = 1 WHERE id = ?1",
                [&id],
            )
            .unwrap();
        let mut ctx = HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: *uuid::Uuid::parse_str(&id).unwrap().as_bytes(),
                role: Some("password_change_required".into()),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state,
            org_context: None,
        };
        assert!(check_password_rotation(&MessageBody::ModelListRequest, &ctx).is_err());
        let change = |current: &str, new: &str| MessageBody::AuthPasswordChangeRequest {
            current_password: current.into(),
            new_password: new.into(),
        };
        assert!(is_sensitive_variant(&change(
            "initial-password",
            "repl-pw8"
        )));
        assert!(handlers::auth_password_change(&change("incorrect", "repl-pw8"), &ctx).is_err());
        // Minimum length boundary: 7 characters are rejected, exactly 8 are accepted.
        assert!(
            handlers::auth_password_change(&change("initial-password", "repl-pw"), &ctx).is_err()
        );
        assert!(
            handlers::auth_password_change(&change("initial-password", "repl-pw8"), &ctx).is_ok()
        );
        let user = crate::db::repository::get_user_account_by_id(&ctx.state.db, &id)
            .unwrap()
            .unwrap();
        assert!(!user.must_change_password);
        assert!(!crate::api::dashboard::auth::verify_password(
            "initial-password",
            &user.password_hash
        ));
        assert!(crate::api::dashboard::auth::verify_password(
            "repl-pw8",
            &user.password_hash
        ));
        assert!(check_password_rotation(&MessageBody::ModelListRequest, &ctx).is_err());
        if let SessionAuth::UserSession { role, .. } = &mut ctx.session {
            *role = Some("user".into());
        }
        assert!(check_password_rotation(&MessageBody::ModelListRequest, &ctx).is_ok());
        ctx.state.db.write().unwrap().execute(
            "UPDATE user_accounts SET password_hash = '!synced-account-no-local-password!', must_change_password = 1 WHERE id = ?1", [&id],
        ).unwrap();
        assert!(check_password_rotation(&MessageBody::ModelListRequest, &ctx).is_err());
        crate::code_studio::remote_proxy::with_remote_origin(
            "verified-test-assertion".into(),
            async {
                assert!(check_password_rotation(&MessageBody::ModelListRequest, &ctx).is_ok());
            },
        )
        .await;
        if let SessionAuth::UserSession { role, .. } = &mut ctx.session {
            *role = Some("password_change_required".into());
        }
        crate::code_studio::remote_proxy::with_remote_origin(
            "verified-test-assertion".into(),
            async {
                assert!(check_password_rotation(&MessageBody::ModelListRequest, &ctx).is_err());
            },
        )
        .await;
    }

    fn authenticated_test_state() -> std::sync::Arc<state::AppState> {
        let state = state::AppState::for_test();
        state.db.write().unwrap().execute(
            "INSERT INTO user_accounts (id, username, password_hash, must_change_password) VALUES (?1, 'dispatch-user', 'test-hash', 0)",
            [uuid::Uuid::nil().to_string()],
        ).unwrap();
        state
    }

    #[tokio::test]
    async fn dispatch_archetype_coverage_real_handlers() {
        use tentaflow_protocol::{AuthLoginRequest, ClusterUpdateRequest};

        // Session user_id = 16 surowych bajtow UUID (raw wire form).
        let user_bytes = *uuid::Uuid::nil().as_bytes();

        let ctx_user = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_bytes,
                role: None,
            },
            correlation_id: 100,
            connection_id: 0,
            resume_secret: None,
            origin: crate::dispatch::RequestOrigin::Local,
            state: authenticated_test_state(),
            org_context: None,
        };

        // R-LIST - admin-only now; empty test DB → empty Vec, valid response.
        let ctx_admin = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_bytes,
                role: Some("admin".to_string()),
            },
            correlation_id: 101,
            connection_id: 0,
            resume_secret: None,
            origin: crate::dispatch::RequestOrigin::Local,
            state: authenticated_test_state(),
            org_context: None,
        };
        let r_list = dispatch(&MessageBody::ApiKeyListRequest, &ctx_admin).await;
        assert!(!r_list.1);
        assert!(matches!(r_list.0, MessageBody::ApiKeyListResponse { .. }));

        let model_list = dispatch(&MessageBody::ModelListRequest, &ctx_user).await;
        assert!(!model_list.1);
        assert!(matches!(
            model_list.0,
            MessageBody::ModelListResponse { .. }
        ));

        let flow_list = dispatch(&MessageBody::FlowListRequest, &ctx_user).await;
        assert!(!flow_list.1);
        assert!(matches!(flow_list.0, MessageBody::FlowListResponse { .. }));

        // W-ACTION login z fake credentials → AuthRequired (real auth check).
        let w_action = dispatch(
            &MessageBody::AuthLoginRequestBody(AuthLoginRequest {
                username: "nonexistent".to_string(),
                password: "wrong".to_string(),
            }),
            &HandlerContext {
                session: SessionAuth::Anonymous,
                correlation_id: 1,
                connection_id: 0,
                resume_secret: None,
                origin: crate::dispatch::RequestOrigin::Local,
                state: authenticated_test_state(),
                org_context: None,
            },
        )
        .await;
        assert!(w_action.1);
        match w_action.0 {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::AuthRequired),
            other => panic!("expected AuthRequired, got {:?}", other),
        }

        // Admin-only handler bez admin role → PolicyDenied.
        let w_update_no_admin = dispatch(
            &MessageBody::ClusterUpdateRequestBody(ClusterUpdateRequest {
                cluster_id: "c1".to_string(),
                name: Some("Prod".to_string()),
                description: None,
                strategy: None,
                failover_enabled: None,
                failover_target: None,
                health_check_interval_ms: None,
                timeout_ms: None,
            }),
            &ctx_user,
        )
        .await;
        assert!(w_update_no_admin.1);
        match w_update_no_admin.0 {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
            other => panic!("expected PolicyDenied, got {:?}", other),
        }
    }

    /// A managed-CLI coding agent (codex/claude-code/grok-build/muse-code) is
    /// never a `services` row any more - it runs through a provider account
    /// and an on-demand bridge instead. `service_manifest_deploy` must refuse
    /// it BEFORE resolving a `DeployMethod`, with a message pointing at the
    /// "Konta agentów" screen, so the wizard can never create a services row
    /// for it.
    #[tokio::test]
    async fn service_manifest_deploy_refuses_a_managed_cli_agent() {
        let user_bytes = *uuid::Uuid::nil().as_bytes();
        let ctx_admin = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_bytes,
                role: Some("admin".to_string()),
            },
            correlation_id: 200,
            connection_id: 0,
            resume_secret: None,
            origin: crate::dispatch::RequestOrigin::Local,
            state: authenticated_test_state(),
            org_context: None,
        };

        let resp = dispatch(
            &MessageBody::DeploymentBody(tentaflow_protocol::DeploymentPayload::ReqStart(
                tentaflow_protocol::ServiceManifestDeployRequest {
                    engine_id: "codex".to_string(),
                    deploy_method: "native".to_string(),
                    node_id: "test-node".to_string(),
                    config_json: "{}".to_string(),
                },
            )),
            &ctx_admin,
        )
        .await;
        assert!(resp.1, "a managed-CLI agent deploy must be refused, not accepted");
        match resp.0 {
            MessageBody::Error(e) => {
                assert_eq!(e.code, ProtocolErrorCode::BadRequest);
                assert!(
                    e.message.contains("Konta agentów"),
                    "the refusal must point at the agent accounts screen: {}",
                    e.message
                );
            }
            other => panic!("expected BadRequest, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn dispatch_api_key_list_request_via_registry() {
        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: [0u8; 16],
                role: Some("admin".to_string()),
            },
            correlation_id: 7,
            connection_id: 0,
            resume_secret: None,
            origin: crate::dispatch::RequestOrigin::Local,
            state: authenticated_test_state(),
            org_context: None,
        };
        let (resp, is_err) = dispatch(&MessageBody::ApiKeyListRequest, &ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        assert!(matches!(resp, MessageBody::ApiKeyListResponse { .. }));
    }

    #[tokio::test]
    async fn dispatch_policy_denies_anonymous_for_api_key_list() {
        let ctx = HandlerContext {
            session: SessionAuth::Anonymous,
            correlation_id: 8,
            connection_id: 0,
            resume_secret: None,
            origin: crate::dispatch::RequestOrigin::Local,
            state: authenticated_test_state(),
            org_context: None,
        };
        let (resp, is_err) = dispatch(&MessageBody::ApiKeyListRequest, &ctx).await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
            _ => panic!("expected PolicyDenied error"),
        }
    }

    /// API key handlers are admin-only (plaster 5): a non-admin user session must
    /// be rejected by the policy gate, not the handler body.
    #[tokio::test]
    async fn dispatch_policy_denies_non_admin_for_api_key_list() {
        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: [0u8; 16],
                role: Some("power_user".to_string()),
            },
            correlation_id: 81,
            connection_id: 0,
            resume_secret: None,
            origin: crate::dispatch::RequestOrigin::Local,
            state: authenticated_test_state(),
            org_context: None,
        };
        let (resp, is_err) = dispatch(&MessageBody::ApiKeyListRequest, &ctx).await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
            _ => panic!("expected PolicyDenied error"),
        }
    }

    #[tokio::test]
    async fn dispatch_model_list_allows_anonymous() {
        let ctx = HandlerContext {
            session: SessionAuth::Anonymous,
            correlation_id: 9,
            connection_id: 0,
            resume_secret: None,
            state: state::AppState::for_test(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };
        let (resp, is_err) = dispatch(&MessageBody::ModelListRequest, &ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        assert!(matches!(resp, MessageBody::ModelListResponse { .. }));
    }

    fn agents_ctx(
        role: &str,
        user_id: [u8; 16],
        state: std::sync::Arc<state::AppState>,
    ) -> HandlerContext {
        let account_id = uuid::Uuid::from_bytes(user_id).to_string();
        {
            let conn = state.db.write().unwrap();
            // `dispatch()` resolves the session's user to a `user_accounts` row
            // and refuses with `AuthRequired` when there is none - before the
            // handler that these tests are about. Callers pass ids that are NOT
            // the seeded admin on purpose (`[99u8; 16]` is "somebody else"), and
            // such a caller must be a real, unprivileged user rather than an
            // unknown one: the question these tests ask is whether a stranger
            // SEES another principal's row, and `AuthRequired` would answer a
            // different question - one about authentication, passing for the
            // wrong reason and covering nothing.
            conn.execute(
                "INSERT OR IGNORE INTO user_accounts (id, username, password_hash) \
                 VALUES (?1, ?1, 'x')",
                [&account_id],
            )
            .unwrap();
            conn.execute(
                "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1",
                [&account_id],
            )
            .unwrap();
        }
        HandlerContext {
            session: SessionAuth::UserSession {
                user_id,
                role: Some(role.to_string()),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state,
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        }
    }

    // The seeded admin (`db::init` -> `seed_defaults`) is the only `user_accounts`
    // row in a fresh test DB; a write's sync-capture stamps the actor and an FK on
    // a random UUID would fail. Admin-write tests must act as this real user.
    fn seeded_admin_bytes() -> [u8; 16] {
        *uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000002")
            .unwrap()
            .as_bytes()
    }

    #[tokio::test]
    async fn agents_upsert_then_list_and_detail_round_trip() {
        use tentaflow_protocol::{
            AgentsDetailRequest, AgentsListRequest, AgentsPayload, AgentsUpsertRequest,
        };
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());

        let upsert = MessageBody::AgentsBody(AgentsPayload::UpsertRequest(AgentsUpsertRequest {
            agent_json: r#"{"name":"agents-roundtrip-test","description":"Finds things","tools":["memory.memory_store","core.skill_view"]}"#.to_string(),
        }));
        let (resp, is_err) = dispatch(&upsert, &admin).await;
        assert!(!is_err, "upsert failed: {:?}", resp);
        let agent_id = match resp {
            MessageBody::AgentsBody(AgentsPayload::UpsertResponse(r)) => r.agent_id,
            other => panic!("expected UpsertResponse, got {:?}", other),
        };
        assert!(!agent_id.is_empty());

        let list = MessageBody::AgentsBody(AgentsPayload::ListRequest(AgentsListRequest {
            enabled: None,
            routable: None,
        }));
        let (resp, is_err) = dispatch(&list, &admin).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        let agents_json = match resp {
            MessageBody::AgentsBody(AgentsPayload::ListResponse(r)) => r.agents_json,
            other => panic!("expected ListResponse, got {:?}", other),
        };
        let rows: serde_json::Value = serde_json::from_str(&agents_json).unwrap();
        // The list also carries the seeded system agents (§3.8), so assert the
        // upserted row is present rather than the exact count. The fixture name
        // is test-owned on purpose: every plausible production name (`general`,
        // `researcher`, `critic`, `code-*`, `generator-*`) is taken by the seed
        // and the soft-uniqueness check would reject the upsert.
        let created = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "agents-roundtrip-test")
            .expect("upserted agent in list");
        // The list summary preloads the tools_json the editor needs.
        assert!(created["tools_json"]
            .as_str()
            .unwrap()
            .contains("memory.memory_store"));

        let detail = MessageBody::AgentsBody(AgentsPayload::DetailRequest(AgentsDetailRequest {
            agent_id: agent_id.clone(),
        }));
        let (resp, is_err) = dispatch(&detail, &admin).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        match resp {
            MessageBody::AgentsBody(AgentsPayload::DetailResponse(r)) => {
                let agent: serde_json::Value = serde_json::from_str(&r.agent_json).unwrap();
                assert_eq!(agent["id"], agent_id);
                assert_eq!(agent["description"], "Finds things");
            }
            other => panic!("expected DetailResponse, got {:?}", other),
        }
    }

    /// Fetches an agent detail row as the JSON object the wire carries.
    async fn agent_detail_value(agent_id: &str, ctx: &HandlerContext) -> serde_json::Value {
        use tentaflow_protocol::{AgentsDetailRequest, AgentsPayload};
        let detail = MessageBody::AgentsBody(AgentsPayload::DetailRequest(AgentsDetailRequest {
            agent_id: agent_id.to_string(),
        }));
        let (resp, is_err) = dispatch(&detail, ctx).await;
        assert!(!is_err, "detail failed: {:?}", resp);
        match resp {
            MessageBody::AgentsBody(AgentsPayload::DetailResponse(r)) => {
                serde_json::from_str(&r.agent_json).expect("detail json")
            }
            other => panic!("expected DetailResponse, got {:?}", other),
        }
    }

    /// Sends a detail row back verbatim through the upsert handler.
    async fn agent_upsert_value(agent: &serde_json::Value, ctx: &HandlerContext) {
        use tentaflow_protocol::{AgentsPayload, AgentsUpsertRequest};
        let upsert = MessageBody::AgentsBody(AgentsPayload::UpsertRequest(AgentsUpsertRequest {
            agent_json: serde_json::to_string(agent).unwrap(),
        }));
        let (resp, is_err) = dispatch(&upsert, ctx).await;
        assert!(!is_err, "upsert failed: {:?}", resp);
    }

    /// The tool allowlist is the security boundary between roster agents, so
    /// "fetch the detail row, change one field, send it back" must not touch it.
    /// Before `AgentDetail` this test failed on the first assert: detail emitted
    /// `tools_json`, upsert read `tools`, and the unknown field was dropped -
    /// every allowlist silently collapsed to `[]`.
    #[tokio::test]
    async fn agents_detail_round_trips_through_upsert_without_losing_the_allowlist() {
        use tentaflow_protocol::{AgentsPayload, AgentsUpsertRequest};
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());

        let create = MessageBody::AgentsBody(AgentsPayload::UpsertRequest(AgentsUpsertRequest {
            agent_json: serde_json::json!({
                "name": "round-tripper",
                "description": "Keeps its tools",
                "system_prompt": "stay in your lane",
                "model": "first-model",
                "tools": ["core.fs_read", "core.fs_grep", "memory.memory_store"],
                "skills": { "names": ["planning"], "tags": ["code"] },
                "params": { "temperature": 0.25 },
                "max_iterations": 33,
                "timeout_secs": 1234,
                "max_subagents": 2,
                "max_spawn_depth": 2,
                "on_child_complete": "continue",
                "routable": false,
                "is_enabled": true,
            })
            .to_string(),
        }));
        let (resp, is_err) = dispatch(&create, &admin).await;
        assert!(!is_err, "create failed: {:?}", resp);
        let agent_id = match resp {
            MessageBody::AgentsBody(AgentsPayload::UpsertResponse(r)) => r.agent_id,
            other => panic!("expected UpsertResponse, got {:?}", other),
        };

        let mut detail = agent_detail_value(&agent_id, &admin).await;
        // The read shape must not leak the storage column names: a field the
        // write side does not know is exactly how the allowlist got erased.
        assert!(
            detail.get("tools_json").is_none(),
            "detail must expose `tools`, not the `tools_json` column: {detail}"
        );
        assert_eq!(
            detail["tools"],
            serde_json::json!(["core.fs_read", "core.fs_grep", "memory.memory_store"])
        );

        // The only edit an "edit one field" client makes.
        detail["model"] = serde_json::json!("second-model");
        agent_upsert_value(&detail, &admin).await;

        let after = agent_detail_value(&agent_id, &admin).await;
        assert_eq!(after["model"], "second-model");
        assert_eq!(
            after["tools"],
            serde_json::json!(["core.fs_read", "core.fs_grep", "memory.memory_store"]),
            "the allowlist must survive a verbatim round trip"
        );
        assert_eq!(after["skills"], detail["skills"]);
        assert_eq!(after["params"], serde_json::json!({ "temperature": 0.25 }));
        assert_eq!(after["system_prompt"], "stay in your lane");
        assert_eq!(after["max_iterations"], 33);
        assert_eq!(after["timeout_secs"], 1234);
        assert_eq!(after["max_subagents"], 2);
        assert_eq!(after["max_spawn_depth"], 2);
        assert_eq!(after["on_child_complete"], "continue");
        assert_eq!(after["routable"], false);
        assert_eq!(after["id"], agent_id);
    }

    /// §15 separation of duties survives the same round trip: after re-sending
    /// every roster agent's detail row, the seeded allowlists are byte-identical
    /// and the reviewer/committer still cannot write.
    #[tokio::test]
    async fn code_studio_roster_survives_a_detail_upsert_round_trip() {
        use crate::agents::tool_in_allowlist;
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());

        const ROSTER: [&str; 8] = [
            "code-orchestrator",
            "code-planner",
            "code-implementer",
            "code-searcher",
            "code-reviewer",
            "code-tester",
            "code-committer",
            "code-critic",
        ];

        let seeded: Vec<(String, String)> = ROSTER
            .iter()
            .map(|name| {
                let agent = crate::db::repository::get_agent_by_name(&state.db, name)
                    .expect("query")
                    .unwrap_or_else(|| panic!("agent '{name}' not seeded"));
                (agent.id, agent.tools_json)
            })
            .collect();
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&seeded[0].1)
                .unwrap()
                .len(),
            29,
            "the orchestrator carries the full Code Studio surface"
        );

        for (agent_id, _) in &seeded {
            let mut detail = agent_detail_value(agent_id, &admin).await;
            detail["model"] = serde_json::json!("roster-model");
            agent_upsert_value(&detail, &admin).await;
        }

        for (name, (agent_id, seeded_tools)) in ROSTER.iter().zip(&seeded) {
            let agent = crate::db::repository::get_agent(&state.db, agent_id)
                .expect("query")
                .expect("agent still there");
            assert_eq!(agent.model.as_deref(), Some("roster-model"));
            assert_eq!(
                serde_json::from_str::<Vec<String>>(&agent.tools_json).unwrap(),
                serde_json::from_str::<Vec<String>>(seeded_tools).unwrap(),
                "{name} lost its seeded allowlist"
            );
            assert!(
                tool_in_allowlist(&agent.tools_json, "core.fs_read", None),
                "{name} must still be able to read"
            );
        }

        let tools = |name: &str| -> String {
            crate::db::repository::get_agent_by_name(&state.db, name)
                .unwrap()
                .unwrap()
                .tools_json
        };
        assert!(!tool_in_allowlist(
            &tools("code-committer"),
            "core.fs_write",
            None
        ));
        assert!(tool_in_allowlist(
            &tools("code-committer"),
            "core.git_commit",
            None
        ));
        assert!(!tool_in_allowlist(
            &tools("code-reviewer"),
            "core.fs_write",
            None
        ));
        assert!(!tool_in_allowlist(
            &tools("code-implementer"),
            "core.git_push",
            None
        ));
        assert!(!tool_in_allowlist(
            &tools("code-tester"),
            "core.git_push",
            None
        ));
    }

    #[tokio::test]
    async fn agents_upsert_denied_for_non_admin() {
        use tentaflow_protocol::{AgentsPayload, AgentsUpsertRequest};
        let state = state::AppState::for_test();
        let user = agents_ctx("user", [3u8; 16], state.clone());
        let upsert = MessageBody::AgentsBody(AgentsPayload::UpsertRequest(AgentsUpsertRequest {
            agent_json: r#"{"name":"x","description":"d"}"#.to_string(),
        }));
        let (resp, is_err) = dispatch(&upsert, &user).await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
            other => panic!("expected PolicyDenied, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn agent_runs_list_filters_to_own_principal_for_non_admin() {
        use tentaflow_protocol::{AgentRunsListRequest, AgentsPayload};
        let state = state::AppState::for_test();
        // Seed an agent + two runs owned by two different principals.
        let owner = uuid::Uuid::from_bytes([7u8; 16]).to_string();
        let other = uuid::Uuid::from_bytes([8u8; 16]).to_string();
        let params = crate::db::models::AgentParams {
            runtime_json: crate::agents::LLM_RUNTIME_JSON,
            id: "agent-1",
            name: "runner",
            display_name: None,
            description: "runs",
            system_prompt: None,
            model: None,
            tools_json: "[]",
            skills_json: "{}",
            params_json: "{}",
            max_iterations: 25,
            timeout_secs: 600,
            max_subagents: 0,
            max_spawn_depth: 1,
            flow_id: None,
            routable: true,
            is_enabled: true,
            on_child_complete: "notify",
            allowed_agents_json: None,
            actor_user_id: None,
        };
        crate::db::repository::upsert_agent(&state.db, &params).unwrap();
        for (id, uid) in [("run-own", &owner), ("run-other", &other)] {
            crate::db::repository::create_agent_run(
                &state.db,
                &crate::db::models::NewAgentRun {
                    id,
                    agent_id: "agent-1",
                    parent_run_id: None,
                    flow_execution_id: None,
                    user_id: Some(uid),
                    org_id: None,
                    prompt: "do it",
                    origin: "system",
                    actor_kind: "system",
                    actor_id: None,
                    actor_user_id: None,
                    correlation_id: None,
                },
            )
            .unwrap();
        }

        let req = MessageBody::AgentsBody(AgentsPayload::RunsListRequest(AgentRunsListRequest {
            agent_id: Some("agent-1".to_string()),
            status: None,
            parent_run_id: None,
        }));

        // Non-admin owner sees only their own run.
        let owner_ctx = agents_ctx("user", [7u8; 16], state.clone());
        let (resp, is_err) = dispatch(&req, &owner_ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        let runs: serde_json::Value = match resp {
            MessageBody::AgentsBody(AgentsPayload::RunsListResponse(r)) => {
                serde_json::from_str(&r.runs_json).unwrap()
            }
            other => panic!("expected RunsListResponse, got {:?}", other),
        };
        let arr = runs.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"], "run-own");

        // Admin sees both runs.
        let admin_ctx = agents_ctx("admin", [1u8; 16], state.clone());
        let (resp, is_err) = dispatch(&req, &admin_ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        let runs: serde_json::Value = match resp {
            MessageBody::AgentsBody(AgentsPayload::RunsListResponse(r)) => {
                serde_json::from_str(&r.runs_json).unwrap()
            }
            other => panic!("expected RunsListResponse, got {:?}", other),
        };
        assert_eq!(runs.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn agent_run_detail_hidden_from_other_principal() {
        use tentaflow_protocol::{AgentRunDetailRequest, AgentsPayload};
        let state = state::AppState::for_test();
        let owner = uuid::Uuid::from_bytes([7u8; 16]).to_string();
        let params = crate::db::models::AgentParams {
            runtime_json: crate::agents::LLM_RUNTIME_JSON,
            id: "agent-2",
            name: "runner-two",
            display_name: None,
            description: "runs",
            system_prompt: None,
            model: None,
            tools_json: "[]",
            skills_json: "{}",
            params_json: "{}",
            max_iterations: 25,
            timeout_secs: 600,
            max_subagents: 0,
            max_spawn_depth: 1,
            flow_id: None,
            routable: true,
            is_enabled: true,
            on_child_complete: "notify",
            allowed_agents_json: None,
            actor_user_id: None,
        };
        crate::db::repository::upsert_agent(&state.db, &params).unwrap();
        crate::db::repository::create_agent_run(
            &state.db,
            &crate::db::models::NewAgentRun {
                id: "run-private",
                agent_id: "agent-2",
                parent_run_id: None,
                flow_execution_id: None,
                user_id: Some(&owner),
                org_id: None,
                prompt: "secret",
                origin: "system",
                actor_kind: "system",
                actor_id: None,
                actor_user_id: None,
                correlation_id: None,
            },
        )
        .unwrap();

        let req = MessageBody::AgentsBody(AgentsPayload::RunDetailRequest(AgentRunDetailRequest {
            run_id: "run-private".to_string(),
        }));
        // A different non-admin principal gets NotFound (not the run body).
        let stranger = agents_ctx("user", [99u8; 16], state.clone());
        let (resp, is_err) = dispatch(&req, &stranger).await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::NotFound),
            other => panic!("expected NotFound, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn run_reply_delivers_for_owner_and_is_acl_gated() {
        use tentaflow_protocol::{
            AgentPermissionReplyRequest, AgentRunReplyRequest, AgentsPayload,
        };
        let state = state::AppState::for_test();
        let owner_bytes = [42u8; 16];
        let owner = uuid::Uuid::from_bytes(owner_bytes).to_string();
        let params = crate::db::models::AgentParams {
            runtime_json: crate::agents::LLM_RUNTIME_JSON,
            id: "agent-r",
            name: "asker",
            display_name: None,
            description: "asks",
            system_prompt: None,
            model: None,
            tools_json: "[]",
            skills_json: "{}",
            params_json: "{}",
            max_iterations: 25,
            timeout_secs: 600,
            max_subagents: 0,
            max_spawn_depth: 1,
            flow_id: None,
            routable: true,
            is_enabled: true,
            on_child_complete: "notify",
            allowed_agents_json: None,
            actor_user_id: None,
        };
        crate::db::repository::upsert_agent(&state.db, &params).unwrap();
        crate::db::repository::create_agent_run(
            &state.db,
            &crate::db::models::NewAgentRun {
                id: "run-ask",
                agent_id: "agent-r",
                parent_run_id: None,
                flow_execution_id: None,
                user_id: Some(&owner),
                org_id: None,
                prompt: "p",
                origin: "system",
                actor_kind: "system",
                actor_id: None,
                actor_user_id: None,
                correlation_id: None,
            },
        )
        .unwrap();

        // Register a pending question for that run.
        let reg = crate::agents::interaction_registry_global();
        let _rx = reg.register(crate::agents::PendingInteraction {
            id: "q-1".into(),
            run_id: "run-ask".into(),
            parent_run_id: None,
            kind: crate::agents::InteractionKind::Question,
            prompt: "which?".into(),
            choices: vec!["a".into()],
            addon_id: None,
            tool_name: None,
            permission: None,
            raised_at_ms: crate::agents::interaction_now_ms(),
            engine_id: None,
            account_id: None,
            user_id: None,
        });

        // A stranger may not answer it - NotFound (no existence leak).
        let stranger = agents_ctx("user", [7u8; 16], state.clone());
        let strange_req =
            MessageBody::AgentsBody(AgentsPayload::RunReplyRequest(AgentRunReplyRequest {
                run_id: "run-ask".into(),
                question_id: "q-1".into(),
                answer: "a".into(),
            }));
        let (_resp, is_err) = dispatch(&strange_req, &stranger).await;
        assert!(is_err, "stranger must be denied");

        // The owner's reply is delivered.
        let owner_ctx = agents_ctx("user", owner_bytes, state.clone());
        let owner_req =
            MessageBody::AgentsBody(AgentsPayload::RunReplyRequest(AgentRunReplyRequest {
                run_id: "run-ask".into(),
                question_id: "q-1".into(),
                answer: "a".into(),
            }));
        let (resp, is_err) = dispatch(&owner_req, &owner_ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        match resp {
            MessageBody::AgentsBody(AgentsPayload::RunReplyResponse(r)) => assert!(r.delivered),
            other => panic!("expected RunReplyResponse, got {:?}", other),
        }

        // A permission reply for a question interaction does not match → not
        // delivered (kind guard), but the handler still succeeds.
        let perm_req = MessageBody::AgentsBody(AgentsPayload::PermissionReplyRequest(
            AgentPermissionReplyRequest {
                run_id: "run-ask".into(),
                request_id: "q-1".into(),
                decision: "deny".into(),
            },
        ));
        let (resp, is_err) = dispatch(&perm_req, &owner_ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        match resp {
            MessageBody::AgentsBody(AgentsPayload::PermissionReplyResponse(r)) => {
                assert!(!r.delivered, "already-answered question must not deliver")
            }
            other => panic!("expected PermissionReplyResponse, got {:?}", other),
        }
    }

    /// A card raised by a flow that has no managed agent run (a chat flow's
    /// `ask_user`) names the flow's own run id, which has no `agent_runs` row. It
    /// carries the authenticated owner, who can answer it; a stranger cannot, and
    /// a card with no owner stays unanswerable.
    #[tokio::test]
    async fn a_card_of_a_flow_run_without_an_agent_row_is_answered_by_its_owner() {
        use tentaflow_protocol::{AgentRunReplyRequest, AgentsPayload};
        let state = state::AppState::for_test();
        let owner_bytes = [43u8; 16];
        let owner = uuid::Uuid::from_bytes(owner_bytes).to_string();
        let reg = crate::agents::interaction_registry_global();
        let card = |id: &str, user: Option<&str>| crate::agents::PendingInteraction {
            id: id.into(),
            run_id: "flow-run-without-row".into(),
            parent_run_id: None,
            kind: crate::agents::InteractionKind::Question,
            prompt: "which?".into(),
            choices: vec![],
            addon_id: None,
            tool_name: None,
            permission: None,
            raised_at_ms: crate::agents::interaction_now_ms(),
            engine_id: None,
            account_id: None,
            user_id: user.map(str::to_string),
        };
        let _owned = reg.register(card("q-flow-owned", Some(&owner)));
        let _orphan = reg.register(card("q-flow-orphan", None));
        let reply = |id: &str| {
            MessageBody::AgentsBody(AgentsPayload::RunReplyRequest(AgentRunReplyRequest {
                run_id: "flow-run-without-row".into(),
                question_id: id.into(),
                answer: "a".into(),
            }))
        };

        let stranger = agents_ctx("user", [8u8; 16], state.clone());
        let (_resp, is_err) = dispatch(&reply("q-flow-owned"), &stranger).await;
        assert!(is_err, "a stranger must be denied");

        let owner_ctx = agents_ctx("user", owner_bytes, state.clone());
        let (resp, is_err) = dispatch(&reply("q-flow-owned"), &owner_ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        match resp {
            MessageBody::AgentsBody(AgentsPayload::RunReplyResponse(r)) => assert!(r.delivered),
            other => panic!("expected RunReplyResponse, got {other:?}"),
        }

        let (_resp, is_err) = dispatch(&reply("q-flow-orphan"), &owner_ctx).await;
        assert!(is_err, "a card with no owner is not answerable by a user");
    }

    #[tokio::test]
    async fn tools_catalog_includes_core_builtins() {
        use tentaflow_protocol::{AgentsPayload, ToolsCatalogRequest};
        let state = state::AppState::for_test();
        // Admin-only: the catalog discloses every addon's tool surface and its
        // sole consumer is the admin-gated agent editor (handler #[policy(Admin)]).
        let admin = agents_ctx("admin", [5u8; 16], state.clone());
        let req =
            MessageBody::AgentsBody(AgentsPayload::ToolsCatalogRequest(ToolsCatalogRequest {}));
        let (resp, is_err) = dispatch(&req, &admin).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        let catalog: serde_json::Value = match resp {
            MessageBody::AgentsBody(AgentsPayload::ToolsCatalogResponse(r)) => {
                serde_json::from_str(&r.tools_json).unwrap()
            }
            other => panic!("expected ToolsCatalogResponse, got {:?}", other),
        };
        // No addon manager in for_test() → addons empty, but core builtins always present.
        let core = catalog["core"].as_array().unwrap();
        assert!(core.iter().any(|t| t["name"] == "core.skill_view"));
        // The completion tool of a process step is granted by the process, never
        // picked into an agent's allow-list.
        assert!(!core.iter().any(|t| t["name"] == "core.task_complete"));
    }

    #[tokio::test]
    async fn tools_catalog_denied_for_non_admin() {
        use tentaflow_protocol::{AgentsPayload, ToolsCatalogRequest};
        let state = state::AppState::for_test();
        let user = agents_ctx("user", [6u8; 16], state.clone());
        let req =
            MessageBody::AgentsBody(AgentsPayload::ToolsCatalogRequest(ToolsCatalogRequest {}));
        let (resp, is_err) = dispatch(&req, &user).await;
        assert!(is_err, "non-admin must be denied the tools catalog");
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
            other => panic!("expected PolicyDenied, got {:?}", other),
        }
    }

    /// Seeds a quarantined hub skill straight through the repository so the
    /// approve/reject handler tests do not have to perform a network import.
    fn seed_quarantine_hub_skill(db: &crate::db::DbPool, id: &str, name: &str) {
        let actor = uuid::Uuid::from_bytes(seeded_admin_bytes()).to_string();
        let params = crate::db::models::SkillParams {
            id,
            name,
            display_name: None,
            description: "Imported from github:acme/skills/x",
            content: "# body",
            tags_json: "[]",
            category: None,
            source: "hub",
            source_ref: Some("github:acme/skills/x@main"),
            status: "quarantine",
            created_by: Some(&actor),
            actor_user_id: Some(&actor),
        };
        crate::db::repository::upsert_skill(db, &params).unwrap();
    }

    #[tokio::test]
    async fn hub_import_rejects_private_url_via_ssrf_guard() {
        use tentaflow_protocol::{SkillsHubImportRequest, SkillsPayload};
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());
        // A loopback target never leaves the box - the public-URL guard denies it
        // before any socket is opened.
        let req =
            MessageBody::SkillsBody(SkillsPayload::HubImportRequest(SkillsHubImportRequest {
                source: "https://127.0.0.1/SKILL.md".to_string(),
                git_ref: None,
            }));
        let (resp, is_err) = dispatch(&req, &admin).await;
        assert!(is_err, "private URL must be rejected");
        match resp {
            MessageBody::Error(e) => {
                assert!(
                    e.message.to_lowercase().contains("local")
                        || e.message.to_lowercase().contains("import failed"),
                    "unexpected error: {}",
                    e.message
                );
            }
            other => panic!("expected Error, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn hub_import_denied_for_non_admin() {
        use tentaflow_protocol::{SkillsHubImportRequest, SkillsPayload};
        let state = state::AppState::for_test();
        let user = agents_ctx("user", [7u8; 16], state.clone());
        let req =
            MessageBody::SkillsBody(SkillsPayload::HubImportRequest(SkillsHubImportRequest {
                source: "acme/skills/x".to_string(),
                git_ref: None,
            }));
        let (resp, is_err) = dispatch(&req, &user).await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
            other => panic!("expected PolicyDenied, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn hub_approve_flips_quarantine_to_active_preserving_provenance() {
        use tentaflow_protocol::{SkillsHubApproveRequest, SkillsPayload};
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());
        let skill_id = "11111111-1111-4111-8111-111111111111";
        seed_quarantine_hub_skill(&state.db, skill_id, "imported-skill");

        let req =
            MessageBody::SkillsBody(SkillsPayload::HubApproveRequest(SkillsHubApproveRequest {
                skill_id: skill_id.to_string(),
            }));
        let (resp, is_err) = dispatch(&req, &admin).await;
        assert!(!is_err, "approve failed: {:?}", resp);
        match resp {
            MessageBody::SkillsBody(SkillsPayload::HubApproveResponse(r)) => assert!(r.approved),
            other => panic!("expected HubApproveResponse, got {:?}", other),
        }
        let skill = crate::db::repository::get_skill(&state.db, skill_id)
            .unwrap()
            .expect("skill present");
        assert_eq!(skill.status, "active");
        assert_eq!(skill.source, "hub");
        assert_eq!(
            skill.source_ref.as_deref(),
            Some("github:acme/skills/x@main"),
            "provenance must survive approval"
        );
    }

    #[tokio::test]
    async fn hub_approve_rejects_non_quarantine_skill() {
        use tentaflow_protocol::{SkillsHubApproveRequest, SkillsPayload};
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());
        let skill_id = "22222222-2222-4222-8222-222222222222";
        seed_quarantine_hub_skill(&state.db, skill_id, "already-active");
        // First approval activates it; a second must be refused (not quarantine).
        let approve =
            MessageBody::SkillsBody(SkillsPayload::HubApproveRequest(SkillsHubApproveRequest {
                skill_id: skill_id.to_string(),
            }));
        let (first, is_err) = dispatch(&approve, &admin).await;
        assert!(!is_err, "dispatch refused: {first:?}");
        let (resp, is_err) = dispatch(&approve, &admin).await;
        assert!(is_err, "re-approving an active skill must fail");
        assert!(matches!(resp, MessageBody::Error(_)));
    }

    #[tokio::test]
    async fn hub_reject_deletes_quarantined_skill() {
        use tentaflow_protocol::{SkillsHubRejectRequest, SkillsPayload};
        let state = state::AppState::for_test();
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());
        let skill_id = "33333333-3333-4333-8333-333333333333";
        seed_quarantine_hub_skill(&state.db, skill_id, "to-reject");

        let req =
            MessageBody::SkillsBody(SkillsPayload::HubRejectRequest(SkillsHubRejectRequest {
                skill_id: skill_id.to_string(),
            }));
        let (resp, is_err) = dispatch(&req, &admin).await;
        assert!(!is_err, "reject failed: {:?}", resp);
        match resp {
            MessageBody::SkillsBody(SkillsPayload::HubRejectResponse(r)) => assert!(r.rejected),
            other => panic!("expected HubRejectResponse, got {:?}", other),
        }
        assert!(
            crate::db::repository::get_skill(&state.db, skill_id)
                .unwrap()
                .is_none(),
            "rejected skill must be deleted"
        );
    }
}

// =============================================================================
// Testy enforcementu widocznosci addonow (list + detail + check + tools)
// =============================================================================

#[cfg(test)]
mod visibility_enforcement_tests {
    use super::*;
    use crate::db::repository;

    /// Helper: koduje UUID user_id do 16 surowych bajtow sesji.
    fn user_id_bytes(id: &str) -> [u8; 16] {
        *uuid::Uuid::parse_str(id).expect("valid uuid").as_bytes()
    }

    /// Helper: tworzy testowy user i rejestruje addon w DB. Zwraca user_id (UUID).
    fn setup_user_and_addon(db: &crate::db::DbPool, username: &str, addon_id: &str) -> String {
        repository::register_addon(db, addon_id, addon_id, "1.0.0", "{}", "linux")
            .expect("register_addon failed");
        repository::create_user_account(db, username, "hash", username, "a@a.pl")
            .expect("create_user failed")
    }

    #[tokio::test]
    async fn test_addons_list_filters_admin_only_for_non_admin() {
        let state = state::AppState::for_test();
        // Dwa addony: jeden admin_only, drugi zwykly.
        repository::register_addon(&state.db, "public-addon", "Public", "1.0.0", "{}", "linux")
            .unwrap();
        repository::register_addon(&state.db, "secret-addon", "Secret", "1.0.0", "{}", "linux")
            .unwrap();
        repository::set_addon_admin_only(&state.db, "secret-addon", true).unwrap();
        let user_id =
            repository::create_user_account(&state.db, "john", "h", "john", "j@j.pl").unwrap();

        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_id_bytes(&user_id),
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };

        let (resp, is_err) = dispatch(&MessageBody::AddonsListRequest, &ctx).await;
        assert!(!is_err, "dispatch refused: {resp:?}");
        match resp {
            MessageBody::AddonsListResponseBody(r) => {
                let ids: Vec<_> = r.addons.iter().map(|a| a.addon_id.as_str()).collect();
                assert!(ids.contains(&"public-addon"));
                assert!(
                    !ids.contains(&"secret-addon"),
                    "non-admin nie powinien widziec admin_only"
                );
            }
            other => panic!("unexpected response: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_addons_list_filters_by_group_visibility() {
        let state = state::AppState::for_test();
        repository::register_addon(&state.db, "grp-addon", "Grp", "1.0.0", "{}", "linux").unwrap();
        let user_id =
            repository::create_user_account(&state.db, "anna", "h", "anna", "a@x.pl").unwrap();
        // Grupa B - user tam NIE nalezy; addon widoczny tylko dla grupy B.
        let gb = repository::create_group(&state.db, "groupB", "").unwrap();
        repository::set_addon_visibility(&state.db, "grp-addon", &gb, true, None).unwrap();

        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_id_bytes(&user_id),
                role: None,
            },
            correlation_id: 2,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };

        let (resp, _) = dispatch(&MessageBody::AddonsListRequest, &ctx).await;
        match resp {
            MessageBody::AddonsListResponseBody(r) => {
                assert!(r.addons.iter().all(|a| a.addon_id != "grp-addon"));
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_addons_list_admin_sees_all() {
        let state = state::AppState::for_test();
        repository::register_addon(&state.db, "a1", "A1", "1.0.0", "{}", "linux").unwrap();
        repository::register_addon(&state.db, "a2", "A2", "1.0.0", "{}", "linux").unwrap();
        repository::set_addon_admin_only(&state.db, "a2", true).unwrap();
        let user_id =
            repository::create_user_account(&state.db, "root", "h", "root", "r@r.pl").unwrap();

        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_id_bytes(&user_id),
                role: Some("admin".to_string()),
            },
            correlation_id: 3,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };

        let (resp, _) = dispatch(&MessageBody::AddonsListRequest, &ctx).await;
        match resp {
            MessageBody::AddonsListResponseBody(r) => {
                assert_eq!(r.addons.len(), 2, "admin powinien widziec wszystkie addony");
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_addon_detail_returns_not_found_for_hidden() {
        let state = state::AppState::for_test();
        let user_id = setup_user_and_addon(&state.db, "bob", "hidden");
        repository::set_addon_admin_only(&state.db, "hidden", true).unwrap();

        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_id_bytes(&user_id),
                role: None,
            },
            correlation_id: 4,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };

        let (resp, is_err) = dispatch(
            &MessageBody::AddonDetailRequestBody(tentaflow_protocol::AddonDetailRequest {
                addon_id: "hidden".to_string(),
            }),
            &ctx,
        )
        .await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::NotFound),
            other => panic!("expected NotFound, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_addon_permission_check_returns_not_found_for_hidden() {
        let state = state::AppState::for_test();
        let user_id = setup_user_and_addon(&state.db, "carol", "hidden2");
        repository::set_addon_admin_only(&state.db, "hidden2", true).unwrap();

        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_id_bytes(&user_id),
                role: None,
            },
            correlation_id: 5,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };

        let (resp, is_err) = dispatch(
            &MessageBody::AddonPermissionCheckRequestBody(
                tentaflow_protocol::AddonPermissionCheckRequest {
                    addon_id: "hidden2".to_string(),
                    permission_id: "some.perm".to_string(),
                    user_id: None,
                },
            ),
            &ctx,
        )
        .await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::NotFound),
            other => panic!("expected NotFound, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_addon_tools_returns_not_found_for_hidden() {
        let state = state::AppState::for_test();
        let user_id = setup_user_and_addon(&state.db, "dave", "hidden3");
        repository::set_addon_admin_only(&state.db, "hidden3", true).unwrap();

        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: user_id_bytes(&user_id),
                role: None,
            },
            correlation_id: 6,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: None,
        };

        let (resp, is_err) = dispatch(
            &MessageBody::AddonToolsRequestBody(tentaflow_protocol::AddonToolsRequest {
                addon_id: "hidden3".to_string(),
            }),
            &ctx,
        )
        .await;
        assert!(is_err);
        match resp {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::NotFound),
            other => panic!("expected NotFound, got {:?}", other),
        }
    }
}

#[cfg(test)]
mod run_sync_handler_tests {
    use super::run_sync_handler;
    use std::time::{Duration, Instant};

    /// A blocking handler body on the only async worker must not delay other tasks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn blocking_handler_does_not_stall_other_tasks() {
        let ticker = tokio::spawn(async {
            let started = Instant::now();
            tokio::time::sleep(Duration::from_millis(20)).await;
            started.elapsed()
        });
        let blocker = tokio::spawn(async {
            run_sync_handler(|| std::thread::sleep(Duration::from_millis(600)));
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let elapsed = ticker.await.expect("ticker");
        assert!(
            elapsed < Duration::from_millis(300),
            "a 20 ms timer waited {elapsed:?} behind a blocking handler"
        );
        blocker.await.expect("blocker");
    }

    #[tokio::test]
    async fn current_thread_runtime_runs_inline() {
        assert_eq!(run_sync_handler(|| 7), 7);
    }
}
