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
pub mod addon_files;
mod addon_client;
pub mod addon_perm_broadcast;
pub mod app_gate;
pub mod alerts;
pub mod api_addresses;
pub mod api_sites;
pub mod app_route;
pub mod audit_broadcast;
pub mod benchmark;
pub mod bus;
#[cfg(feature = "camera")]
pub mod camera_admin;
#[cfg(feature = "camera")]
pub mod camera_detections;
mod chat_turns;
pub mod code_studio;
pub mod collab;
pub mod compliance_admin;
pub mod environment;
pub mod events_browser;
pub mod external_services;
pub mod flow_apps;
pub mod flow_trial;
pub mod handlers;
pub mod legal_admin;
pub mod maps;
pub mod meeting_live_broadcast;
pub mod mesh_write_handlers;
pub mod metrics;
pub mod ml_studio;
pub mod ml_studio_remote_import;
pub mod model_conversion;
pub mod model_metrics;
pub mod local_model;
pub mod model_register;
pub(crate) mod model_rights;
pub(crate) mod read_rights;
pub mod org_structure;
pub mod organizations;
mod process_records;
pub mod processes;
mod profiling;
pub mod project_studio;
pub mod provider_account;
pub mod recorder;
pub mod request_log;
pub mod resume_token;
pub mod robot_cloud;
pub mod robots;
pub mod role_catalog;
pub mod run_events;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod s3;
pub mod second_factor;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub mod tables;
pub mod sla;
pub mod state;
pub mod storage_admin;
pub mod stream;
pub mod stream_handlers;
mod subject_rights;
pub mod subscription;
pub mod system_event_broadcast;
pub mod takeout;
pub mod tentanas;
pub mod tentaquant;
pub mod tentavm;
pub mod documents;
pub mod image_apps;
mod picture;
pub mod prompts;
pub mod text_rules;
pub mod token_usage;
pub mod ui_lanes;
pub mod ui_channel;
pub mod vision_import;

pub use state::AppState;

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

/// Iterator po wszystkich zarejestrowanych handlerach (dla admin UI / docs).
pub fn all_handlers() -> impl Iterator<Item = &'static HandlerMeta> {
    registry().values().copied()
}

// =============================================================================
// Dispatch helper - glowny entry point dla ws_binary
// =============================================================================

const PASSWORD_CHANGE_REQUIRED: &str = "password change required";

/// The reason of a refusal that says no more than that the person lacks the
/// right. The console knows what it asked for and says it in words.
const NO_RIGHT: &str = "no_right";

/// Refuses a person who lacks a right; `message` names it for the log.
pub(crate) fn no_right(message: impl Into<String>) -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::PolicyDenied, message).because(NO_RIGHT, [("", ""); 0])
}

/// Refuses a person whom not an administrator but the owner of the project or
/// the workspace can let do this.
pub(crate) fn ask_owner(message: impl Into<String>) -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::PolicyDenied, message)
        .because("ask_owner", [("", ""); 0])
}

/// What a request is for, as the audit log names it, where the request says so.
fn asked_about(body: &MessageBody) -> Option<String> {
    match body {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        MessageBody::S3Body(request) => s3::asked_about(request),
        _ => None,
    }
}

/// Writes in the audit log that this session was refused `operation` on
/// `about`. An answer that is no refusal of a right is left out, also the one
/// that only sends the person to change their password first.
pub(crate) fn record_refusal(
    ctx: &HandlerContext,
    operation: &str,
    about: Option<String>,
    error: &ProtocolError,
) {
    if error.code != ProtocolErrorCode::PolicyDenied || error.message == PASSWORD_CHANGE_REQUIRED {
        return;
    }
    // The gate of the model or the flow has written which one it was.
    if error.reason.as_ref().is_some_and(model_rights::names_what_is_missing) {
        return;
    }
    let (user, reason) = match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => (
            Some(uuid::Uuid::from_bytes(*user_id).to_string()),
            NO_RIGHT,
        ),
        _ => (None, "not_signed_in"),
    };
    crate::audit::access::refused(
        &ctx.state.db,
        user.as_deref(),
        operation,
        about,
        reason,
        &error.message,
    );
}

/// Lets a request of a connection in, with the role its account has now: the
/// connection outlives the role it was opened with.
pub fn admit(body: &MessageBody, ctx: &mut HandlerContext) -> Result<(), ProtocolError> {
    let account = check_account(body, ctx)?;
    if let (Some(account), SessionAuth::UserSession { role, .. }) = (account, &mut ctx.session) {
        *role = Some(account.session_role().to_string());
    }
    Ok(())
}

/// Refuses a request of an account that is gone, switched off or has to change
/// its password first. `None` for what such an account may ask all the same.
fn check_account(
    body: &MessageBody,
    ctx: &HandlerContext,
) -> Result<Option<crate::db::models::UserAccount>, ProtocolError> {
    let SessionAuth::UserSession { user_id, role } = &ctx.session else {
        return Ok(None);
    };
    if matches!(
        body,
        MessageBody::AuthMeRequest
            | MessageBody::AuthLoginRequestBody(_)
            | MessageBody::AuthPasswordChangeRequest { .. }
            | MessageBody::MetaHeartbeat { .. }
            | MessageBody::MetaSchemaVersionCheck { .. }
            | MessageBody::IamBody(
                tentaflow_protocol::IamPayload::ReqLogout
                    | tentaflow_protocol::IamPayload::ReqSessionActivity { .. }
            )
    ) {
        return Ok(None);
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
            PASSWORD_CHANGE_REQUIRED,
        ));
    }
    Ok(Some(user))
}

/// Test-only: makes the context's session a REAL, active, non-rotating account
/// in the context's own database.
///
/// `dispatch()` runs `check_account` before any policy gate, so a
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
    if let Err(error) = check_account(body, ctx) {
        return (MessageBody::Error(error), true);
    }
    let variant_name = variant_name_of(body);
    let Some(handler) = find(variant_name) else {
        return (
            MessageBody::Error(ProtocolError {
                code: ProtocolErrorCode::NotImplemented,
                message: format!("no handler registered for {}", variant_name),
                trace_id: None,
                reason: None,
            }),
            true,
        );
    };

    if !handler.required_auth.session_satisfies(&ctx.session) {
        let error = no_right(format!(
            "{} requires {:?} session",
            variant_name, handler.required_auth
        ));
        record_refusal(ctx, variant_name, asked_about(body), &error);
        return (MessageBody::Error(error), true);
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
    if let MessageBody::Error(error) = &result.0 {
        record_refusal(ctx, variant_name, asked_about(body), error);
    }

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
    // S3 key secrets, shown once to the caller that created or rotated the key,
    // links to files, which need no other key, and the key bundle with its
    // passphrase (plan decision P9).
    if matches!(
        body,
        MessageBody::S3Body(
            tentaflow_protocol::s3::S3Payload::KeyCreateResponse { .. }
                | tentaflow_protocol::s3::S3Payload::KeyRotateResponse { .. }
                | tentaflow_protocol::s3::S3Payload::ObjectPresignResponse { .. }
                | tentaflow_protocol::s3::S3Payload::KeyBundleExportRequest { .. }
                | tentaflow_protocol::s3::S3Payload::KeyBundleExportResponse { .. }
                | tentaflow_protocol::s3::S3Payload::KeyBundleImportRequest { .. }
                | tentaflow_protocol::s3::S3Payload::KeyBundleImportResponse { .. }
                | tentaflow_protocol::s3::S3Payload::RemovedInstanceKeysExportRequest { .. }
                | tentaflow_protocol::s3::S3Payload::RemovedInstanceKeysExportResponse { .. }
        )
    ) {
        return true;
    }
    // What a person asks tables about may have somebody's number in it, and the
    // answer has their data.
    if matches!(
        body,
        MessageBody::TablesBody(
            tentaflow_protocol::tables::TablesPayload::QueryRequest { .. }
                | tentaflow_protocol::tables::TablesPayload::QueryResponse { .. }
                | tentaflow_protocol::tables::TablesPayload::QueryPartResponse { .. }
                | tentaflow_protocol::tables::TablesPayload::SavedPutRequest { .. }
                | tentaflow_protocol::tables::TablesPayload::SavedListResponse { .. }
                // A value of the file that did not fit is shown back.
                | tentaflow_protocol::tables::TablesPayload::JobResponse { .. }
                // The name of a file may name a person.
                | tentaflow_protocol::tables::TablesPayload::FilesResponse { .. }
                | tentaflow_protocol::tables::TablesPayload::FileUsesRequest { .. }
                | tentaflow_protocol::tables::TablesPayload::FileUsesResponse { .. }
        )
    ) {
        return true;
    }
    // Passwords typed again, codes from a phone, its secret and the recovery codes.
    if matches!(
        body,
        MessageBody::IamBody(
            tentaflow_protocol::IamPayload::ResSecondFactorNeeded { .. }
                | tentaflow_protocol::IamPayload::ReqSecondFactorStart { .. }
                | tentaflow_protocol::IamPayload::ResSecondFactorSetup { .. }
                | tentaflow_protocol::IamPayload::ReqSecondFactorConfirm { .. }
                | tentaflow_protocol::IamPayload::ReqSecondFactorCodes { .. }
                | tentaflow_protocol::IamPayload::ResSecondFactorCodes { .. }
                | tentaflow_protocol::IamPayload::ReqSecondFactorOff { .. }
        )
    ) {
        return true;
    }
    // The password or key of an external service, on its way in.
    if matches!(
        body,
        MessageBody::ExternalServiceBody(
            tentaflow_protocol::ExternalServicePayload::SaveRequest { .. }
                | tentaflow_protocol::ExternalServicePayload::CheckRequest { .. }
        )
    ) {
        return true;
    }
    // The password of the mail server, on its way in, and web addresses with a secret in them.
    if matches!(
        body,
        MessageBody::AlertsBody(
            tentaflow_protocol::alerts::AlertsPayload::ServerSetRequest { .. }
                | tentaflow_protocol::alerts::AlertsPayload::RecipientSetRequest { .. }
                | tentaflow_protocol::alerts::AlertsPayload::TrialRequest { .. }
        )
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
        MessageBody::ChatTurnsRequestBody(_) => "ChatTurnsRequest",
        MessageBody::ChatTurnsResponseBody(_) => "ChatTurnsResponse",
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
            tentaflow_protocol::ProfilingPayload::InstallRequest(_) => "ProfilingInstallRequest",
            tentaflow_protocol::ProfilingPayload::InstallResponse(_) => "ProfilingInstallResponse",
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
            tentaflow_protocol::ComplianceAdminPayload::GovernanceRequest { .. } => "ComplianceGovernanceRequest",
            tentaflow_protocol::ComplianceAdminPayload::GovernanceResponse { .. } => "ComplianceGovernanceResponse",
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
            tentaflow_protocol::SchedulerPayload::PreviewRequest(_) => "SchedulerPreviewRequest",
            tentaflow_protocol::SchedulerPayload::PreviewResponse(_) => "SchedulerPreviewResponse",
        },
        MessageBody::AddonDocumentBody(p) => match p {
            tentaflow_protocol::AddonDocumentPayload::UploadChunkRequest(_) => {
                "AddonDocumentUploadChunkRequest"
            }
            tentaflow_protocol::AddonDocumentPayload::UploadChunkResponse(_) => {
                "AddonDocumentUploadChunkResponse"
            }
            tentaflow_protocol::AddonDocumentPayload::FileReadRequest(_) => {
                "AddonDocumentFileReadRequest"
            }
            tentaflow_protocol::AddonDocumentPayload::FileReadResponse(_) => {
                "AddonDocumentFileReadResponse"
            }
            tentaflow_protocol::AddonDocumentPayload::UploadAbortRequest(_) => {
                "AddonDocumentUploadAbortRequest"
            }
            tentaflow_protocol::AddonDocumentPayload::UploadAbortResponse(_) => {
                "AddonDocumentUploadAbortResponse"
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
            tentaflow_protocol::MlStudioPayload::SpeechRequest { .. } => "MlStudioSpeechRequest",
            tentaflow_protocol::MlStudioPayload::SpeechResponse { .. } => "MlStudioSpeechResponse",
            tentaflow_protocol::MlStudioPayload::InviteCandidatesRequest { .. } => {
                "MlStudioInviteCandidatesRequest"
            }
            tentaflow_protocol::MlStudioPayload::InviteCandidatesResponse { .. } => {
                "MlStudioInviteCandidatesResponse"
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
        MessageBody::PromptsBody(p) => match p {
            tentaflow_protocol::PromptsPayload::ListRequest => "PromptsListRequest",
            tentaflow_protocol::PromptsPayload::ListResponse { .. } => "PromptsListResponse",
            tentaflow_protocol::PromptsPayload::GetRequest { .. } => "PromptsGetRequest",
            tentaflow_protocol::PromptsPayload::GetResponse { .. } => "PromptsGetResponse",
            tentaflow_protocol::PromptsPayload::VersionRequest { .. } => "PromptsVersionRequest",
            tentaflow_protocol::PromptsPayload::VersionResponse { .. } => "PromptsVersionResponse",
            tentaflow_protocol::PromptsPayload::SaveRequest { .. } => "PromptsSaveRequest",
            tentaflow_protocol::PromptsPayload::RestoreRequest { .. } => "PromptsRestoreRequest",
            tentaflow_protocol::PromptsPayload::SavedResponse { .. } => "PromptsSavedResponse",
            tentaflow_protocol::PromptsPayload::OutdatedResponse { .. } => "PromptsOutdatedResponse",
            tentaflow_protocol::PromptsPayload::DeleteRequest { .. } => "PromptsDeleteRequest",
            tentaflow_protocol::PromptsPayload::DeleteResponse { .. } => "PromptsDeleteResponse",
        },
        MessageBody::FlowAppsBody(p) => {
            use tentaflow_protocol::flow_apps::FlowAppsPayload as P;
            match p {
                P::GetRequest { .. } => "FlowAppsGetRequest",
                P::GetResponse { .. } => "FlowAppsGetResponse",
                P::StartRequest { .. } => "FlowAppsStartRequest",
                P::StartResponse { .. } => "FlowAppsStartResponse",
                P::RunsRequest { .. } => "FlowAppsRunsRequest",
                P::RunsResponse { .. } => "FlowAppsRunsResponse",
                P::ResultRequest { .. } => "FlowAppsResultRequest",
                P::ResultResponse { .. } => "FlowAppsResultResponse",
                P::StopRequest { .. } => "FlowAppsStopRequest",
                P::StopResponse { .. } => "FlowAppsStopResponse",
            }
        }
        MessageBody::ImageAppsBody(p) => match p {
            tentaflow_protocol::image_apps::ImageAppsPayload::ModelsRequest { .. } => "ImageAppsModelsRequest",
            tentaflow_protocol::image_apps::ImageAppsPayload::ModelsResponse { .. } => "ImageAppsModelsResponse",
            tentaflow_protocol::image_apps::ImageAppsPayload::GetRequest { .. } => "ImageAppsGetRequest",
            tentaflow_protocol::image_apps::ImageAppsPayload::GetResponse { .. } => "ImageAppsGetResponse",
            tentaflow_protocol::image_apps::ImageAppsPayload::GroupsRequest => "ImageAppsGroupsRequest",
            tentaflow_protocol::image_apps::ImageAppsPayload::GroupsResponse { .. } => "ImageAppsGroupsResponse",
            tentaflow_protocol::image_apps::ImageAppsPayload::SaveRequest { .. } => "ImageAppsSaveRequest",
            tentaflow_protocol::image_apps::ImageAppsPayload::SavedResponse { .. } => "ImageAppsSavedResponse",
        },
        MessageBody::ModelRegisterBody(p) => match p {
            tentaflow_protocol::model_register::Payload::ListRequest => "ModelRegisterListRequest",
            tentaflow_protocol::model_register::Payload::ListResponse { .. } => {
                "ModelRegisterListResponse"
            }
            tentaflow_protocol::model_register::Payload::GetRequest { .. } => {
                "ModelRegisterGetRequest"
            }
            tentaflow_protocol::model_register::Payload::GetResponse { .. } => {
                "ModelRegisterGetResponse"
            }
        },
        MessageBody::LocalModelBody(p) => {
            use tentaflow_protocol::local_model::Payload;
            match p {
                Payload::CheckRequest { .. } => "LocalModelCheckRequest",
                Payload::CheckResponse(_) => "LocalModelCheckResponse",
                Payload::UploadStartRequest { .. } => "LocalModelUploadStartRequest",
                Payload::UploadStartResponse { .. } => "LocalModelUploadStartResponse",
                Payload::UploadChunkRequest { .. } => "LocalModelUploadChunkRequest",
                Payload::UploadChunkResponse { .. } => "LocalModelUploadChunkResponse",
                Payload::UploadFinishRequest { .. } => "LocalModelUploadFinishRequest",
                Payload::UploadFinishResponse(_) => "LocalModelUploadFinishResponse",
                Payload::UploadCancelRequest { .. } => "LocalModelUploadCancelRequest",
                Payload::UploadCancelResponse {} => "LocalModelUploadCancelResponse",
            }
        }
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
        MessageBody::RulesBody(p) => match p {
            tentaflow_protocol::RulesPayload::ListRequest => "RulesListRequest",
            tentaflow_protocol::RulesPayload::ListResponse { .. } => "RulesListResponse",
            tentaflow_protocol::RulesPayload::SaveRequest { .. } => "RulesSaveRequest",
            tentaflow_protocol::RulesPayload::SaveResponse { .. } => "RulesSaveResponse",
            tentaflow_protocol::RulesPayload::DeleteRequest { .. } => "RulesDeleteRequest",
            tentaflow_protocol::RulesPayload::DeleteResponse { .. } => "RulesDeleteResponse",
            tentaflow_protocol::RulesPayload::PreviewRequest { .. } => "RulesPreviewRequest",
            tentaflow_protocol::RulesPayload::PreviewResponse { .. } => "RulesPreviewResponse",
            tentaflow_protocol::RulesPayload::SttTestRequest { .. } => "RulesSttTestRequest",
            tentaflow_protocol::RulesPayload::SttTestResponse { .. } => "RulesSttTestResponse",
            tentaflow_protocol::RulesPayload::SpeakRequest { .. } => "RulesSpeakRequest",
            tentaflow_protocol::RulesPayload::SpeakResponse { .. } => "RulesSpeakResponse",
        },
        MessageBody::DocumentsBody(p) => match p {
            tentaflow_protocol::DocumentsPayload::PurposesListRequest => "DocumentsPurposesListRequest",
            tentaflow_protocol::DocumentsPayload::PurposesListResponse { .. } => "DocumentsPurposesListResponse",
            tentaflow_protocol::DocumentsPayload::PurposeSaveRequest { .. } => "DocumentsPurposeSaveRequest",
            tentaflow_protocol::DocumentsPayload::PurposeSaveResponse { .. } => "DocumentsPurposeSaveResponse",
            tentaflow_protocol::DocumentsPayload::PurposeDeleteRequest { .. } => "DocumentsPurposeDeleteRequest",
            tentaflow_protocol::DocumentsPayload::PurposeDeleteResponse { .. } => "DocumentsPurposeDeleteResponse",
            tentaflow_protocol::DocumentsPayload::TemplatesListRequest { .. } => "DocumentsTemplatesListRequest",
            tentaflow_protocol::DocumentsPayload::TemplatesListResponse { .. } => "DocumentsTemplatesListResponse",
            tentaflow_protocol::DocumentsPayload::UploadChunkRequest { .. } => "DocumentsUploadChunkRequest",
            tentaflow_protocol::DocumentsPayload::UploadChunkResponse { .. } => "DocumentsUploadChunkResponse",
            tentaflow_protocol::DocumentsPayload::UploadDiscardRequest { .. } => "DocumentsUploadDiscardRequest",
            tentaflow_protocol::DocumentsPayload::UploadDiscardResponse => "DocumentsUploadDiscardResponse",
            tentaflow_protocol::DocumentsPayload::TemplateCommitRequest { .. } => "DocumentsTemplateCommitRequest",
            tentaflow_protocol::DocumentsPayload::TemplateCommitResponse { .. } => "DocumentsTemplateCommitResponse",
            tentaflow_protocol::DocumentsPayload::TemplateInspectRequest { .. } => "DocumentsTemplateInspectRequest",
            tentaflow_protocol::DocumentsPayload::TemplateInspectResponse { .. } => "DocumentsTemplateInspectResponse",
            tentaflow_protocol::DocumentsPayload::TemplateLayoutSaveRequest { .. } => "DocumentsTemplateLayoutSaveRequest",
            tentaflow_protocol::DocumentsPayload::TemplateLayoutSaveResponse { .. } => "DocumentsTemplateLayoutSaveResponse",
            tentaflow_protocol::DocumentsPayload::TemplateDeleteRequest { .. } => "DocumentsTemplateDeleteRequest",
            tentaflow_protocol::DocumentsPayload::TemplateDeleteResponse { .. } => "DocumentsTemplateDeleteResponse",
            tentaflow_protocol::DocumentsPayload::BrandAssetCommitRequest { .. } => "DocumentsBrandAssetCommitRequest",
            tentaflow_protocol::DocumentsPayload::BrandAssetCommitResponse { .. } => "DocumentsBrandAssetCommitResponse",
            tentaflow_protocol::DocumentsPayload::BrandKitGetRequest => "DocumentsBrandKitGetRequest",
            tentaflow_protocol::DocumentsPayload::BrandKitGetResponse { .. } => "DocumentsBrandKitGetResponse",
            tentaflow_protocol::DocumentsPayload::BrandKitSaveRequest { .. } => "DocumentsBrandKitSaveRequest",
            tentaflow_protocol::DocumentsPayload::BrandKitSaveResponse { .. } => "DocumentsBrandKitSaveResponse",
            tentaflow_protocol::DocumentsPayload::BrandPreviewRequest { .. } => "DocumentsBrandPreviewRequest",
            tentaflow_protocol::DocumentsPayload::BrandPreviewResponse { .. } => "DocumentsBrandPreviewResponse",
            tentaflow_protocol::DocumentsPayload::SampleRequest { .. } => "DocumentsSampleRequest",
            tentaflow_protocol::DocumentsPayload::SampleResponse { .. } => "DocumentsSampleResponse",
            tentaflow_protocol::DocumentsPayload::GeneratedListRequest { .. } => "DocumentsGeneratedListRequest",
            tentaflow_protocol::DocumentsPayload::GeneratedListResponse { .. } => "DocumentsGeneratedListResponse",
            tentaflow_protocol::DocumentsPayload::GeneratedReadRequest { .. } => "DocumentsGeneratedReadRequest",
            tentaflow_protocol::DocumentsPayload::GeneratedReadResponse { .. } => "DocumentsGeneratedReadResponse",
            tentaflow_protocol::DocumentsPayload::GeneratedDeleteRequest { .. } => "DocumentsGeneratedDeleteRequest",
            tentaflow_protocol::DocumentsPayload::GeneratedDeleteResponse { .. } => "DocumentsGeneratedDeleteResponse",
        },
        MessageBody::VisionBody(p) => match p {
            tentaflow_protocol::VisionInferPayload::InferRequest(_) => "VisionInferRequest",
            tentaflow_protocol::VisionInferPayload::InferResponse(_) => "VisionInferResponse",
        },
        MessageBody::RerankBody(p) => match p {
            tentaflow_protocol::RerankExchange::Request(_) => "RerankRequest",
            tentaflow_protocol::RerankExchange::Response(_) => "RerankResponse",
        },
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
        MessageBody::TlsCertificateSetRequestBody(_) => "TlsCertificateSetRequest",
        MessageBody::TlsCertificateResetRequest => "TlsCertificateResetRequest",
        MessageBody::TlsCertificateChangeResponseBody(_) => "TlsCertificateChangeResponse",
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
            tentaflow_protocol::IamPayload::ReqSubjectRights { .. } => "IamSubjectRightsRequest",
            tentaflow_protocol::IamPayload::ResSubjectRights { .. } => "IamSubjectRightsResponse",
            tentaflow_protocol::IamPayload::ResOk => "IamOkResponse",
            tentaflow_protocol::IamPayload::ReqListOrganizations => "IamListOrganizationsRequest",
            tentaflow_protocol::IamPayload::ResListOrganizations { .. } => {
                "IamListOrganizationsResponse"
            }
            tentaflow_protocol::IamPayload::ReqOrganizationsOverview => {
                "IamOrganizationsOverviewRequest"
            }
            tentaflow_protocol::IamPayload::ResOrganizationsOverview { .. } => {
                "IamOrganizationsOverviewResponse"
            }
            tentaflow_protocol::IamPayload::ReqCreateOrganization { .. } => {
                "IamCreateOrganizationRequest"
            }
            tentaflow_protocol::IamPayload::ResCreateOrganization { .. } => {
                "IamCreateOrganizationResponse"
            }
            tentaflow_protocol::IamPayload::ReqOrganizationDeletionPreview { .. } => {
                "IamOrganizationDeletionPreviewRequest"
            }
            tentaflow_protocol::IamPayload::ResOrganizationDeletionPreview { .. } => {
                "IamOrganizationDeletionPreviewResponse"
            }
            tentaflow_protocol::IamPayload::ReqDeleteOrganization { .. } => {
                "IamDeleteOrganizationRequest"
            }
            tentaflow_protocol::IamPayload::ReqOrganizationDeletionProgress { .. } => {
                "IamOrganizationDeletionProgressRequest"
            }
            tentaflow_protocol::IamPayload::ResOrganizationDeletionProgress { .. } => {
                "IamOrganizationDeletionProgressResponse"
            }
            tentaflow_protocol::IamPayload::ReqConfirmDatabaseCleared { .. } => {
                "IamConfirmDatabaseClearedRequest"
            }
            tentaflow_protocol::IamPayload::ReqOrganizationsOnNode { .. } => {
                "IamOrganizationsOnNodeRequest"
            }
            tentaflow_protocol::IamPayload::ResOrganizationsOnNode { .. } => {
                "IamOrganizationsOnNodeResponse"
            }
            tentaflow_protocol::IamPayload::ReqOrganizationMembers { .. } => {
                "IamOrganizationMembersRequest"
            }
            tentaflow_protocol::IamPayload::ResOrganizationMembers { .. } => {
                "IamOrganizationMembersResponse"
            }
            tentaflow_protocol::IamPayload::ReqSetOrganizationMember { .. } => {
                "IamSetOrganizationMemberRequest"
            }
            tentaflow_protocol::IamPayload::ReqRemoveOrganizationMember { .. } => {
                "IamRemoveOrganizationMemberRequest"
            }
            tentaflow_protocol::IamPayload::ReqLogout => "IamLogoutRequest",
            tentaflow_protocol::IamPayload::ReqSessionActivity { .. } => {
                "IamSessionActivityRequest"
            }
            tentaflow_protocol::IamPayload::ResSessionActivity { .. } => {
                "IamSessionActivityResponse"
            }
            tentaflow_protocol::IamPayload::ReqApiSites => "IamApiSitesRequest",
            tentaflow_protocol::IamPayload::ReqApiSiteAdd { .. } => "IamApiSiteAddRequest",
            tentaflow_protocol::IamPayload::ReqApiSiteRemove { .. } => "IamApiSiteRemoveRequest",
            tentaflow_protocol::IamPayload::ResApiSites { .. } => "IamApiSitesResponse",
            tentaflow_protocol::IamPayload::ReqApiAddresses => "IamApiAddressesRequest",
            tentaflow_protocol::IamPayload::ReqApiAddressSet { .. } => "IamApiAddressSetRequest",
            tentaflow_protocol::IamPayload::ReqApiAddressRemove { .. } => {
                "IamApiAddressRemoveRequest"
            }
            tentaflow_protocol::IamPayload::ResApiAddresses { .. } => "IamApiAddressesResponse",
            tentaflow_protocol::IamPayload::ResSecondFactorNeeded { .. } => {
                "IamSecondFactorNeededResponse"
            }
            tentaflow_protocol::IamPayload::ReqSecondFactor => "IamSecondFactorRequest",
            tentaflow_protocol::IamPayload::ResSecondFactor { .. } => "IamSecondFactorResponse",
            tentaflow_protocol::IamPayload::ReqSecondFactorStart { .. } => {
                "IamSecondFactorStartRequest"
            }
            tentaflow_protocol::IamPayload::ResSecondFactorSetup { .. } => {
                "IamSecondFactorSetupResponse"
            }
            tentaflow_protocol::IamPayload::ReqSecondFactorConfirm { .. } => {
                "IamSecondFactorConfirmRequest"
            }
            tentaflow_protocol::IamPayload::ReqSecondFactorCodes { .. } => {
                "IamSecondFactorCodesRequest"
            }
            tentaflow_protocol::IamPayload::ResSecondFactorCodes { .. } => {
                "IamSecondFactorCodesResponse"
            }
            tentaflow_protocol::IamPayload::ReqSecondFactorOff { .. } => {
                "IamSecondFactorOffRequest"
            }
            tentaflow_protocol::IamPayload::ReqSecondFactorClear { .. } => {
                "IamSecondFactorClearRequest"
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
        MessageBody::UiChannelEnvelope(_) => "UiChannelEnvelope",
        MessageBody::KnowledgeCbor(_) => "KnowledgeCbor",
        MessageBody::KnowledgeEnvelope(_) => "KnowledgeEnvelope",
        MessageBody::CollabCbor(_) => "CollabCbor",
        MessageBody::CollabEnvelope(_) => "CollabEnvelope",
        MessageBody::AddonClientModuleRequest { .. } => "AddonClientModuleRequest",
        MessageBody::AddonClientModuleChunk { .. } => "AddonClientModuleChunk",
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
            tentaflow_protocol::EventsPayload::TreeRequest { .. } => "EventsTreeRequest",
            tentaflow_protocol::EventsPayload::TreeResponse { .. } => "EventsTreeResponse",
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
                Ps::ProjectInheritancePreviewRequest { .. } => {
                    "ProjectStudioProjectInheritancePreviewRequest"
                }
                Ps::ProjectInheritancePreviewResponse { .. } => {
                    "ProjectStudioProjectInheritancePreviewResponse"
                }
                Ps::ProjectInheritanceSaveRequest { .. } => {
                    "ProjectStudioProjectInheritanceSaveRequest"
                }
                Ps::ProjectInheritanceSaveResult { .. } => {
                    "ProjectStudioProjectInheritanceSaveResult"
                }
                Ps::ProjectLifecyclePreviewRequest { .. } => {
                    "ProjectStudioProjectLifecyclePreviewRequest"
                }
                Ps::ProjectLifecyclePreviewResponse { .. } => {
                    "ProjectStudioProjectLifecyclePreviewResponse"
                }
                Ps::ProjectLifecycleRequest { .. } => "ProjectStudioProjectLifecycleRequest",
                Ps::ProjectLifecycleResult { .. } => "ProjectStudioProjectLifecycleResult",
                Ps::ProjectScopePreviewRequest { .. } => "ProjectStudioProjectScopePreviewRequest",
                Ps::ProjectScopePreviewResponse { .. } => {
                    "ProjectStudioProjectScopePreviewResponse"
                }
                Ps::KnowledgeGraphRequest { .. } => "ProjectStudioKnowledgeGraphRequest",
                Ps::KnowledgeGraphResponse { .. } => "ProjectStudioKnowledgeGraphResponse",
                Ps::TentaGrafStatusRequest { .. } => "ProjectStudioTentaGrafStatusRequest",
                Ps::TentaGrafStatusResponse { .. } => "ProjectStudioTentaGrafStatusResponse",
                Ps::TentaGrafBuildRequest { .. } => "ProjectStudioTentaGrafBuildRequest",
                Ps::TentaGrafBuildResponse { .. } => "ProjectStudioTentaGrafBuildResponse",
                Ps::TaskNotPursuedRequest { .. } => "ProjectStudioTaskNotPursuedRequest",
                Ps::TaskNotPursuedResult { .. } => "ProjectStudioTaskNotPursuedResult",
                Ps::TaskTransferPreviewRequest { .. } => "ProjectStudioTaskTransferPreviewRequest",
                Ps::TaskTransferPreviewResponse { .. } => {
                    "ProjectStudioTaskTransferPreviewResponse"
                }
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
                Ps::NotesListRequest { .. } => "ProjectStudioNotesListRequest",
                Ps::NotesWatchRequest { .. } => "ProjectStudioNotesWatchRequest",
                Ps::NotesListResponse { .. } => "ProjectStudioNotesListResponse",
                Ps::NotesChanges { .. } => "ProjectStudioNotesChanges",
                Ps::ChatAccessWatchRequest { .. } => "ProjectStudioChatAccessWatchRequest",
                Ps::ChatVisibility { .. } => "ProjectStudioChatVisibility",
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
                Ps::SourceFileIndexedTextRequest { .. } => {
                    "ProjectStudioSourceFileIndexedTextRequest"
                }
                Ps::SourceFileIndexedTextResponse { .. } => {
                    "ProjectStudioSourceFileIndexedTextResponse"
                }
                Ps::SourceFileOriginalRequest { .. } => "ProjectStudioSourceFileOriginalRequest",
                Ps::SourceFileOriginalResponse { .. } => "ProjectStudioSourceFileOriginalResponse",
                Ps::SourceFilePageRequest { .. } => "ProjectStudioSourceFilePageRequest",
                Ps::SourceFilePageResponse { .. } => "ProjectStudioSourceFilePageResponse",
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
                Ps::AttachmentUploadStatusRequest { .. } => {
                    "ProjectStudioAttachmentUploadStatusRequest"
                }
                Ps::AttachmentUploadChunkRequest { .. } => {
                    "ProjectStudioAttachmentUploadChunkRequest"
                }
                Ps::AttachmentUploadCancelRequest { .. } => {
                    "ProjectStudioAttachmentUploadCancelRequest"
                }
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
                Ps::AttachmentUploadStatusResponse { .. } => {
                    "ProjectStudioAttachmentUploadStatusResponse"
                }
                Ps::AttachmentUploadChunkResponse { .. } => {
                    "ProjectStudioAttachmentUploadChunkResponse"
                }
                Ps::AttachmentUploadCancelResult { .. } => {
                    "ProjectStudioAttachmentUploadCancelResult"
                }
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
                        Access::FunctionDeleteRequest { .. } => {
                            "ProjectStudioFunctionDeleteRequest"
                        }
                        Access::FunctionDeleteResult { .. } => "ProjectStudioFunctionDeleteResult",
                        Access::MemberAccessSetRequest { .. } => {
                            "ProjectStudioMemberAccessSetRequest"
                        }
                        Access::MemberAccessSetResult { .. } => {
                            "ProjectStudioMemberAccessSetResult"
                        }
                    }
                }
                Ps::Service(payload) => {
                    use tentaflow_protocol::project_studio::service::ProjectServicePayload as Service;
                    match payload {
                        Service::ReportsListRequest { .. } => "ProjectStudioServiceReportsListRequest",
                        Service::ReportsListResponse { .. } => "ProjectStudioServiceReportsListResponse",
                        Service::ReportGetRequest { .. } => "ProjectStudioServiceReportGetRequest",
                        Service::ReportGetResponse { .. } => "ProjectStudioServiceReportGetResponse",
                        Service::ReportCreateRequest { .. } => "ProjectStudioServiceReportCreateRequest",
                        Service::ReportCreateResponse { .. } => "ProjectStudioServiceReportCreateResponse",
                        Service::ReportStepRequest { .. } => "ProjectStudioServiceReportStepRequest",
                        Service::ReportStepResponse { .. } => "ProjectStudioServiceReportStepResponse",
                        Service::StartPreviewRequest { .. } => "ProjectStudioServiceStartPreviewRequest",
                        Service::StartPreviewResponse { .. } => "ProjectStudioServiceStartPreviewResponse",
                        Service::SettingsGetRequest { .. } => "ProjectStudioServiceSettingsGetRequest",
                        Service::SettingsGetResponse { .. } => "ProjectStudioServiceSettingsGetResponse",
                        Service::SettingsSaveRequest { .. } => "ProjectStudioServiceSettingsSaveRequest",
                        Service::SettingsSaveResponse { .. } => "ProjectStudioServiceSettingsSaveResponse",
                        Service::WatchTakeRequest { .. } => "ProjectStudioServiceWatchTakeRequest",
                        Service::WatchTakeResult { .. } => "ProjectStudioServiceWatchTakeResult",
                        Service::ReportsExportRequest { .. } => "ProjectStudioServiceReportsExportRequest",
                        Service::ReportsExportResponse { .. } => "ProjectStudioServiceReportsExportResponse",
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
                Bp::LogQueryRequest { .. } => "BusLogQueryRequest",
                Bp::LogQueryResponse { .. } => "BusLogQueryResponse",
                Bp::LogExternalScriptRequest { .. } => "BusLogExternalScriptRequest",
                Bp::LogExternalScriptResponse { .. } => "BusLogExternalScriptResponse",
                Bp::LogSourcesRequest { .. } => "BusLogSourcesRequest",
                Bp::LogSourcesResponse { .. } => "BusLogSourcesResponse",
                Bp::StatsQueryRequest { .. } => "BusStatsQueryRequest",
                Bp::StatsQueryResponse { .. } => "BusStatsQueryResponse",
                Bp::StatsSubscribeRequest { .. } => "BusStatsSubscribeRequest",
                Bp::StatsEvent { .. } => "BusStatsEvent",
                Bp::StatsExternalScriptRequest { .. } => "BusStatsExternalScriptRequest",
                Bp::StatsExternalScriptResponse { .. } => "BusStatsExternalScriptResponse",
                Bp::StatsSettingsGetRequest => "BusStatsSettingsGetRequest",
                Bp::StatsSettingsGetResponse { .. } => "BusStatsSettingsGetResponse",
                Bp::StatsSettingsSetRequest { .. } => "BusStatsSettingsSetRequest",
                Bp::StatsSettingsSetResponse { .. } => "BusStatsSettingsSetResponse",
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
                Tn::ElasticArrayImportScanResponse { .. } => {
                    "TentaNasElasticArrayImportScanResponse"
                }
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
                Tn::ElasticArrayAddDiskAbortRequest { .. } => {
                    "TentaNasElasticArrayAddDiskAbortRequest"
                }
                Tn::ElasticArrayReplaceDiskRequest { .. } => {
                    "TentaNasElasticArrayReplaceDiskRequest"
                }
                Tn::ElasticArrayDestroyRequest { .. } => "TentaNasElasticArrayDestroyRequest",
                Tn::ElasticArrayMoverRequest { .. } => "TentaNasElasticArrayMoverRequest",
                Tn::ElasticMoverScheduleSetRequest { .. } => {
                    "TentaNasElasticMoverScheduleSetRequest"
                }
                Tn::ElasticSyncScheduleSetRequest { .. } => "TentaNasElasticSyncScheduleSetRequest",
                Tn::ElasticScrubScheduleSetRequest { .. } => {
                    "TentaNasElasticScrubScheduleSetRequest"
                }
                Tn::ElasticFolderCacheSetRequest { .. } => "TentaNasElasticFolderCacheSetRequest",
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
                P::PeopleOptionsRequest { .. } => "ProcessPeopleOptionsRequest",
                P::PeopleOptionsResponse { .. } => "ProcessPeopleOptionsResponse",
                P::TaskPeoplePreviewRequest { .. } => "ProcessTaskPeoplePreviewRequest",
                P::TaskPeoplePreviewResponse { .. } => "ProcessTaskPeoplePreviewResponse",
                P::TaskListRequest { .. } => "ProcessTaskListRequest",
                P::TaskListResponse { .. } => "ProcessTaskListResponse",
                P::TaskTakeRequest { .. } => "ProcessTaskTakeRequest",
                P::TaskReleaseRequest { .. } => "ProcessTaskReleaseRequest",
                P::TaskAssignRequest { .. } => "ProcessTaskAssignRequest",
                P::TaskPeopleResponse { .. } => "ProcessTaskPeopleResponse",
                P::FormListRequest { .. } => "ProcessFormListRequest",
                P::FormListResponse { .. } => "ProcessFormListResponse",
                P::FormBindingSetRequest { .. } => "ProcessFormBindingSetRequest",
                P::FormBindingSetResponse { .. } => "ProcessFormBindingSetResponse",
                P::RecordListRequest { .. } => "ProcessRecordListRequest",
                P::RecordListResponse { .. } => "ProcessRecordListResponse",
                P::RecordGetRequest { .. } => "ProcessRecordGetRequest",
                P::RecordCreateRequest { .. } => "ProcessRecordCreateRequest",
                P::RecordStartRequest { .. } => "ProcessRecordStartRequest",
                P::RecordEditRequest { .. } => "ProcessRecordEditRequest",
                P::RecordCommentAddRequest { .. } => "ProcessRecordCommentAddRequest",
                P::RecordCommentRemoveRequest { .. } => "ProcessRecordCommentRemoveRequest",
                P::RecordActionRequest { .. } => "ProcessRecordActionRequest",
                P::RecordRemindRequest { .. } => "ProcessRecordRemindRequest",
                P::RecordTaskCompleteRequest { .. } => "ProcessRecordTaskCompleteRequest",
                P::RecordResponse { .. } => "ProcessRecordResponse",
                P::RecordFileAddRequest { .. } => "ProcessRecordFileAddRequest",
                P::RecordFileAddResponse { .. } => "ProcessRecordFileAddResponse",
                P::RecordFileReadRequest { .. } => "ProcessRecordFileReadRequest",
                P::RecordFileReadResponse { .. } => "ProcessRecordFileReadResponse",
                P::RecordLookupRequest { .. } => "ProcessRecordLookupRequest",
                P::RecordLookupResponse { .. } => "ProcessRecordLookupResponse",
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
                O::ExportRequest { .. } => "OrgStructureExportRequest",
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
                O::PositionTransferRequest { .. } => "OrgStructurePositionTransferRequest",
                O::FunctionalLineEndRequest { .. } => "OrgStructureFunctionalLineEndRequest",
                O::OrderSetRequest { .. } => "OrgStructureOrderSetRequest",
                O::DraftGetRequest { .. } => "OrgStructureDraftGetRequest",
                O::DraftSaveRequest { .. } => "OrgStructureDraftSaveRequest",
                O::DraftResponse { .. } => "OrgStructureDraftResponse",
                O::PhotoListRequest { .. } => "OrgStructurePhotoListRequest",
                O::PhotoListResponse { .. } => "OrgStructurePhotoListResponse",
                O::PhotoSetRequest { .. } => "OrgStructurePhotoSetRequest",
                O::CoverResponse { .. } => "OrgStructureCoverResponse",
                O::CoverRangeRequest { .. } => "OrgStructureCoverRangeRequest",
                O::CoverRangeResponse { .. } => "OrgStructureCoverRangeResponse",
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
                O::ChangeSetRejectRequest { .. } => "OrgStructureChangeSetRejectRequest",
                O::ChangeSetWithdrawRequest { .. } => "OrgStructureChangeSetWithdrawRequest",
                O::ChangeSetPreviewRequest { .. } => "OrgStructureChangeSetPreviewRequest",
                O::ChangeSetResponse { .. } => "OrgStructureChangeSetResponse",
                O::ChangeSetPreviewResponse { .. } => "OrgStructureChangeSetPreviewResponse",
                O::HandoverListRequest { .. } => "OrgStructureHandoverListRequest",
                O::HandoverListResponse { .. } => "OrgStructureHandoverListResponse",
                O::HandoverApplyRequest { .. } => "OrgStructureHandoverApplyRequest",
                O::HandoverApplyResponse { .. } => "OrgStructureHandoverApplyResponse",
                O::HandoverRetryRequest { .. } => "OrgStructureHandoverRetryRequest",
                O::HandoverCancelRequest { .. } => "OrgStructureHandoverCancelRequest",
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
        MessageBody::ExternalServiceBody(p) => {
            use tentaflow_protocol::ExternalServicePayload as P;
            match p {
                P::ListRequest {} => "ExternalServiceListRequest",
                P::ListResponse { .. } => "ExternalServiceListResponse",
                P::GetRequest { .. } => "ExternalServiceGetRequest",
                P::GetResponse { .. } => "ExternalServiceGetResponse",
                P::SaveRequest { .. } => "ExternalServiceSaveRequest",
                P::SaveResponse { .. } => "ExternalServiceSaveResponse",
                P::DeleteRequest { .. } => "ExternalServiceDeleteRequest",
                P::DeleteResponse {} => "ExternalServiceDeleteResponse",
                P::CheckRequest { .. } => "ExternalServiceCheckRequest",
                P::CheckResponse { .. } => "ExternalServiceCheckResponse",
                P::AccessSetRequest { .. } => "ExternalServiceAccessSetRequest",
                P::AccessSetResponse { .. } => "ExternalServiceAccessSetResponse",
                P::SubjectSearchRequest { .. } => "ExternalServiceSubjectSearchRequest",
                P::SubjectSearchResponse { .. } => "ExternalServiceSubjectSearchResponse",
                P::OperationsRequest { .. } => "ExternalServiceOperationsRequest",
                P::OperationsResponse { .. } => "ExternalServiceOperationsResponse",
                P::LoadRequest { .. } => "ExternalServiceLoadRequest",
                P::LoadResponse { .. } => "ExternalServiceLoadResponse",
            }
        }
        MessageBody::FlowTrialBody(p) => match p {
            tentaflow_protocol::FlowTrialPayload::Request { .. } => "FlowTrialRequest",
            tentaflow_protocol::FlowTrialPayload::Response {} => "FlowTrialResponse",
        },
        MessageBody::TakeoutBody(p) => {
            use tentaflow_protocol::takeout::TakeoutPayload as T;
            match p {
                T::StatusRequest {} => "TakeoutStatusRequest",
                T::StatusResponse { .. } => "TakeoutStatusResponse",
                T::SurveyRequest { .. } => "TakeoutSurveyRequest",
                T::SurveyResponse { .. } => "TakeoutSurveyResponse",
                T::PlaceRequest { .. } => "TakeoutPlaceRequest",
                T::PlaceResponse { .. } => "TakeoutPlaceResponse",
                T::StartRequest { .. } => "TakeoutStartRequest",
                T::PauseRequest {} => "TakeoutPauseRequest",
                T::ResumeRequest {} => "TakeoutResumeRequest",
                T::MissedRequest {} => "TakeoutMissedRequest",
                T::MissedResponse { .. } => "TakeoutMissedResponse",
            }
        }
        MessageBody::AlertsBody(p) => {
            use tentaflow_protocol::alerts::AlertsPayload as A;
            match p {
                A::StateRequest { .. } => "AlertsStateRequest",
                A::StateResponse { .. } => "AlertsStateResponse",
                A::ServerSetRequest { .. } => "AlertsServerSetRequest",
                A::RecipientSetRequest { .. } => "AlertsRecipientSetRequest",
                A::RecipientRemoveRequest { .. } => "AlertsRecipientRemoveRequest",
                A::ChangedResponse {} => "AlertsChangedResponse",
                A::TrialRequest { .. } => "AlertsTrialRequest",
                A::TrialResponse { .. } => "AlertsTrialResponse",
            }
        }
        MessageBody::RequestLogBody(p) => {
            use tentaflow_protocol::request_log::RequestLogPayload as R;
            match p {
                R::ListRequest { .. } => "RequestLogListRequest",
                R::ListResponse { .. } => "RequestLogListResponse",
                R::ExportRequest { .. } => "RequestLogExportRequest",
                R::ExportResponse { .. } => "RequestLogExportResponse",
                R::StoreRequest { .. } => "RequestLogStoreRequest",
                R::StoreSetRequest { .. } => "RequestLogStoreSetRequest",
                R::StoreResponse { .. } => "RequestLogStoreResponse",
                R::DataActionsRequest { .. } => "RequestLogDataActionsRequest",
                R::DataActionsSetRequest { .. } => "RequestLogDataActionsSetRequest",
                R::DataActionsResponse { .. } => "RequestLogDataActionsResponse",
            }
        }
        MessageBody::TablesBody(p) => {
            use tentaflow_protocol::tables::TablesPayload as T;
            match p {
                T::StatusRequest {} => "TablesStatusRequest",
                T::StatusResponse { .. } => "TablesStatusResponse",
                T::EnableRequest { .. } => "TablesEnableRequest",
                T::DisableRequest {} => "TablesDisableRequest",
                T::CopyRequest {} => "TablesCopyRequest",
                T::CopyListRequest {} => "TablesCopyListRequest",
                T::CopyListResponse { .. } => "TablesCopyListResponse",
                T::RestoreRequest { .. } => "TablesRestoreRequest",
                T::TakeNewerRequest { .. } => "TablesTakeNewerRequest",
                T::LeaveNewerRequest {} => "TablesLeaveNewerRequest",
                T::DoneResponse {} => "TablesDoneResponse",
                T::CollectionListRequest {} => "TablesCollectionListRequest",
                T::CollectionListResponse { .. } => "TablesCollectionListResponse",
                T::CollectionAddRequest { .. } => "TablesCollectionAddRequest",
                T::CollectionAddResponse { .. } => "TablesCollectionAddResponse",
                T::CollectionChangeRequest { .. } => "TablesCollectionChangeRequest",
                T::CollectionRemoveRequest { .. } => "TablesCollectionRemoveRequest",
                T::AccessListRequest { .. } => "TablesAccessListRequest",
                T::AccessListResponse { .. } => "TablesAccessListResponse",
                T::AccessSetRequest { .. } => "TablesAccessSetRequest",
                T::TableListRequest { .. } => "TablesTableListRequest",
                T::TableListResponse { .. } => "TablesTableListResponse",
                T::TableRequest { .. } => "TablesTableRequest",
                T::TableResponse { .. } => "TablesTableResponse",
                T::QueryRequest { .. } => "TablesQueryRequest",
                T::QueryResponse { .. } => "TablesQueryResponse",
                T::QueryPartRequest { .. } => "TablesQueryPartRequest",
                T::QueryPartResponse { .. } => "TablesQueryPartResponse",
                T::QueryStopRequest { .. } => "TablesQueryStopRequest",
                T::SavedListRequest {} => "TablesSavedListRequest",
                T::SavedListResponse { .. } => "TablesSavedListResponse",
                T::SavedPutRequest { .. } => "TablesSavedPutRequest",
                T::SavedPutResponse { .. } => "TablesSavedPutResponse",
                T::SavedRemoveRequest { .. } => "TablesSavedRemoveRequest",
                T::JournalRequest { .. } => "TablesJournalRequest",
                T::JournalResponse { .. } => "TablesJournalResponse",
                T::LimitsRequest {} => "TablesLimitsRequest",
                T::LimitsResponse { .. } => "TablesLimitsResponse",
                T::LimitsSetRequest { .. } => "TablesLimitsSetRequest",
                T::WhoFindRequest { .. } => "TablesWhoFindRequest",
                T::WhoFindResponse { .. } => "TablesWhoFindResponse",
                T::AppendRequest { .. } => "TablesAppendRequest",
                T::AppendResponse { .. } => "TablesAppendResponse",
                T::JobRequest { .. } => "TablesJobRequest",
                T::JobResponse { .. } => "TablesJobResponse",
                T::FilesCheckRequest {} => "TablesFilesCheckRequest",
                T::FilesRequest { .. } => "TablesFilesRequest",
                T::FilesResponse { .. } => "TablesFilesResponse",
                T::FileUsesRequest { .. } => "TablesFileUsesRequest",
                T::FileUsesResponse { .. } => "TablesFileUsesResponse",
            }
        }
        MessageBody::S3Body(p) => {
            use tentaflow_protocol::s3::S3Payload as S;
            // A request for one bucket only goes by its own name.
            let p = match p {
                S::BoundRequest { request, .. } => request,
                p => p,
            };
            match p {
                S::BoundRequest { .. } => "S3BoundRequest",
                S::NodeStatusRequest { .. } => "S3NodeStatusRequest",
                S::NodeStatusResponse { .. } => "S3NodeStatusResponse",
                S::NodeSettingsSetRequest { .. } => "S3NodeSettingsSetRequest",
                S::NodeSettingsSetResponse { .. } => "S3NodeSettingsSetResponse",
                S::AccessLogVerifyRequest { .. } => "S3AccessLogVerifyRequest",
                S::AccessLogVerifyResponse { .. } => "S3AccessLogVerifyResponse",
                S::AccessLogRequest { .. } => "S3AccessLogRequest",
                S::AccessLogResponse { .. } => "S3AccessLogResponse",
                S::BucketListRequest { .. } => "S3BucketListRequest",
                S::BucketListResponse { .. } => "S3BucketListResponse",
                S::BucketCreateRequest { .. } => "S3BucketCreateRequest",
                S::BucketCreateResponse { .. } => "S3BucketCreateResponse",
                S::BucketDeleteRequest { .. } => "S3BucketDeleteRequest",
                S::BucketDeleteResponse { .. } => "S3BucketDeleteResponse",
                S::KeyListRequest { .. } => "S3KeyListRequest",
                S::KeyListResponse { .. } => "S3KeyListResponse",
                S::KeyCreateRequest { .. } => "S3KeyCreateRequest",
                S::KeyCreateResponse { .. } => "S3KeyCreateResponse",
                S::KeyRotateRequest { .. } => "S3KeyRotateRequest",
                S::KeyRotateResponse { .. } => "S3KeyRotateResponse",
                S::KeySetStatusRequest { .. } => "S3KeySetStatusRequest",
                S::KeySetStatusResponse { .. } => "S3KeySetStatusResponse",
                S::KeyDeleteRequest { .. } => "S3KeyDeleteRequest",
                S::KeyDeleteResponse { .. } => "S3KeyDeleteResponse",
                S::AclListRequest { .. } => "S3AclListRequest",
                S::AclListResponse { .. } => "S3AclListResponse",
                S::AclSetRequest { .. } => "S3AclSetRequest",
                S::AclSetResponse { .. } => "S3AclSetResponse",
                S::AclClearRequest { .. } => "S3AclClearRequest",
                S::AclClearResponse { .. } => "S3AclClearResponse",
                S::BucketSetArchiveRequest { .. } => "S3BucketSetArchiveRequest",
                S::BucketSetArchiveResponse { .. } => "S3BucketSetArchiveResponse",
                S::BucketQuotaSetRequest { .. } => "S3BucketQuotaSetRequest",
                S::BucketQuotaSetResponse { .. } => "S3BucketQuotaSetResponse",
                S::QuotaSetRequest { .. } => "S3QuotaSetRequest",
                S::QuotaSetResponse { .. } => "S3QuotaSetResponse",
                S::QuotaListRequest { .. } => "S3QuotaListRequest",
                S::QuotaListResponse { .. } => "S3QuotaListResponse",
                S::BucketEventsGetRequest { .. } => "S3BucketEventsGetRequest",
                S::BucketEventsGetResponse { .. } => "S3BucketEventsGetResponse",
                S::BucketEventsSetRequest { .. } => "S3BucketEventsSetRequest",
                S::BucketEventsSetResponse { .. } => "S3BucketEventsSetResponse",
                S::QuiesceRequest { .. } => "S3QuiesceRequest",
                S::QuiesceResponse { .. } => "S3QuiesceResponse",
                S::ResumeRequest { .. } => "S3ResumeRequest",
                S::ResumeResponse { .. } => "S3ResumeResponse",
                S::LifecycleRunRequest { .. } => "S3LifecycleRunRequest",
                S::LifecycleRunResponse { .. } => "S3LifecycleRunResponse",
                S::SpaceTemplateListRequest { .. } => "S3SpaceTemplateListRequest",
                S::SpaceTemplateListResponse { .. } => "S3SpaceTemplateListResponse",
                S::SpaceCreateRequest { .. } => "S3SpaceCreateRequest",
                S::SpaceCreateResponse { .. } => "S3SpaceCreateResponse",
                S::BucketSecurityGetRequest { .. } => "S3BucketSecurityGetRequest",
                S::BucketSecurityGetResponse { .. } => "S3BucketSecurityGetResponse",
                S::BucketEncryptionSetRequest { .. } => "S3BucketEncryptionSetRequest",
                S::BucketEncryptionSetResponse { .. } => "S3BucketEncryptionSetResponse",
                S::BucketPolicySetRequest { .. } => "S3BucketPolicySetRequest",
                S::BucketPolicySetResponse { .. } => "S3BucketPolicySetResponse",
                S::BucketPublicAccessBlockSetRequest { .. } => {
                    "S3BucketPublicAccessBlockSetRequest"
                }
                S::BucketPublicAccessBlockSetResponse { .. } => {
                    "S3BucketPublicAccessBlockSetResponse"
                }
                S::SecurityGetRequest { .. } => "S3SecurityGetRequest",
                S::SecurityGetResponse { .. } => "S3SecurityGetResponse",
                S::SecuritySetRequest { .. } => "S3SecuritySetRequest",
                S::SecuritySetResponse { .. } => "S3SecuritySetResponse",
                S::KekRotateRequest { .. } => "S3KekRotateRequest",
                S::KekRotateResponse { .. } => "S3KekRotateResponse",
                S::StsRotateRequest { .. } => "S3StsRotateRequest",
                S::StsRotateResponse { .. } => "S3StsRotateResponse",
                S::StsRevokeRequest { .. } => "S3StsRevokeRequest",
                S::StsRevokeResponse { .. } => "S3StsRevokeResponse",
                S::KeyBundleExportRequest { .. } => "S3KeyBundleExportRequest",
                S::KeyBundleExportResponse { .. } => "S3KeyBundleExportResponse",
                S::KeyBundleImportRequest { .. } => "S3KeyBundleImportRequest",
                S::KeyBundleImportResponse { .. } => "S3KeyBundleImportResponse",
                S::VolumeOrphansRequest { .. } => "S3VolumeOrphansRequest",
                S::VolumeOrphansResponse { .. } => "S3VolumeOrphansResponse",
                S::VolumeOrphanAdoptRequest { .. } => "S3VolumeOrphanAdoptRequest",
                S::VolumeOrphanAdoptResponse { .. } => "S3VolumeOrphanAdoptResponse",
                S::VolumeOrphanPurgeRequest { .. } => "S3VolumeOrphanPurgeRequest",
                S::VolumeOrphanPurgeResponse { .. } => "S3VolumeOrphanPurgeResponse",
                S::VolumeClaimRequest { .. } => "S3VolumeClaimRequest",
                S::VolumeClaimResponse { .. } => "S3VolumeClaimResponse",
                S::RemovedInstanceKeysListRequest { .. } => "S3RemovedInstanceKeysListRequest",
                S::RemovedInstanceKeysListResponse { .. } => "S3RemovedInstanceKeysListResponse",
                S::RemovedInstanceKeysExportRequest { .. } => "S3RemovedInstanceKeysExportRequest",
                S::RemovedInstanceKeysExportResponse { .. } => {
                    "S3RemovedInstanceKeysExportResponse"
                }
                S::RemovedInstanceKeysPurgeRequest { .. } => "S3RemovedInstanceKeysPurgeRequest",
                S::RemovedInstanceKeysPurgeResponse { .. } => "S3RemovedInstanceKeysPurgeResponse",
                S::RemovedInstanceKeysPurgeStopRequest { .. } => {
                    "S3RemovedInstanceKeysPurgeStopRequest"
                }
                S::RemovedInstanceKeysPurgeStopResponse { .. } => {
                    "S3RemovedInstanceKeysPurgeStopResponse"
                }
                S::HostListRequest { .. } => "S3HostListRequest",
                S::HostListResponse { .. } => "S3HostListResponse",
                S::HostRemoveRequest { .. } => "S3HostRemoveRequest",
                S::HostRemoveResponse { .. } => "S3HostRemoveResponse",
                S::NodeCheckRequest { .. } => "S3NodeCheckRequest",
                S::NodeCheckResponse { .. } => "S3NodeCheckResponse",
                S::HostSwitchRequest { .. } => "S3HostSwitchRequest",
                S::HostSwitchResponse { .. } => "S3HostSwitchResponse",
                S::BucketConfigGetRequest { .. } => "S3BucketConfigGetRequest",
                S::BucketConfigGetResponse { .. } => "S3BucketConfigGetResponse",
                S::BucketVersioningSetRequest { .. } => "S3BucketVersioningSetRequest",
                S::BucketVersioningSetResponse { .. } => "S3BucketVersioningSetResponse",
                S::BucketLockSetRequest { .. } => "S3BucketLockSetRequest",
                S::BucketLockSetResponse { .. } => "S3BucketLockSetResponse",
                S::BucketCleanupSetRequest { .. } => "S3BucketCleanupSetRequest",
                S::BucketCleanupSetResponse { .. } => "S3BucketCleanupSetResponse",
                S::BucketCorsSetRequest { .. } => "S3BucketCorsSetRequest",
                S::BucketCorsSetResponse { .. } => "S3BucketCorsSetResponse",
                S::BucketTagsSetRequest { .. } => "S3BucketTagsSetRequest",
                S::BucketTagsSetResponse { .. } => "S3BucketTagsSetResponse",
                S::BucketAccessGetRequest { .. } => "S3BucketAccessGetRequest",
                S::BucketAccessGetResponse { .. } => "S3BucketAccessGetResponse",
                S::BucketAccessSetRequest { .. } => "S3BucketAccessSetRequest",
                S::BucketAccessSetResponse { .. } => "S3BucketAccessSetResponse",
                S::SubjectFindRequest { .. } => "S3SubjectFindRequest",
                S::SubjectFindResponse { .. } => "S3SubjectFindResponse",
                S::BucketRightsRequest { .. } => "S3BucketRightsRequest",
                S::BucketRightsResponse { .. } => "S3BucketRightsResponse",
                S::SharedBucketListRequest { .. } => "S3SharedBucketListRequest",
                S::SharedBucketListResponse { .. } => "S3SharedBucketListResponse",
                S::KeyRightsRequest { .. } => "S3KeyRightsRequest",
                S::KeyRightsResponse { .. } => "S3KeyRightsResponse",
                S::InstanceOverviewRequest { .. } => "S3InstanceOverviewRequest",
                S::InstanceOverviewResponse { .. } => "S3InstanceOverviewResponse",
                S::CertificateGetRequest { .. } => "S3CertificateGetRequest",
                S::CertificateGetResponse { .. } => "S3CertificateGetResponse",
                S::ObjectListRequest { .. } => "S3ObjectListRequest",
                S::ObjectListResponse { .. } => "S3ObjectListResponse",
                S::ObjectVersionListRequest { .. } => "S3ObjectVersionListRequest",
                S::ObjectVersionListResponse { .. } => "S3ObjectVersionListResponse",
                S::ObjectHeadRequest { .. } => "S3ObjectHeadRequest",
                S::ObjectHeadResponse { .. } => "S3ObjectHeadResponse",
                S::ObjectOpenableRequest { .. } => "S3ObjectOpenableRequest",
                S::ObjectOpenableResponse { .. } => "S3ObjectOpenableResponse",
                S::ObjectPresignRequest { .. } => "S3ObjectPresignRequest",
                S::ObjectPresignResponse { .. } => "S3ObjectPresignResponse",
                S::ObjectDeleteRequest { .. } => "S3ObjectDeleteRequest",
                S::ObjectDeleteResponse { .. } => "S3ObjectDeleteResponse",
                S::ObjectRestoreRequest { .. } => "S3ObjectRestoreRequest",
                S::ObjectRestoreResponse { .. } => "S3ObjectRestoreResponse",
                S::ObjectPurgeRequest { .. } => "S3ObjectPurgeRequest",
                S::ObjectPurgeResponse { .. } => "S3ObjectPurgeResponse",
                S::ObjectPurgeStatusRequest { .. } => "S3ObjectPurgeStatusRequest",
                S::ObjectRetentionSetRequest { .. } => "S3ObjectRetentionSetRequest",
                S::ObjectRetentionSetResponse { .. } => "S3ObjectRetentionSetResponse",
                S::ObjectLegalHoldSetRequest { .. } => "S3ObjectLegalHoldSetRequest",
                S::ObjectLegalHoldSetResponse { .. } => "S3ObjectLegalHoldSetResponse",
                S::ObjectTagsSetRequest { .. } => "S3ObjectTagsSetRequest",
                S::ObjectTagsSetResponse { .. } => "S3ObjectTagsSetResponse",
                S::ObjectSearchRequest { .. } => "S3ObjectSearchRequest",
                S::ObjectSearchResponse { .. } => "S3ObjectSearchResponse",
                S::ObjectSearchPartRequest { .. } => "S3ObjectSearchPartRequest",
                S::ObjectSearchPartResponse { .. } => "S3ObjectSearchPartResponse",
                S::ObjectDescribeRequest { .. } => "S3ObjectDescribeRequest",
                S::ObjectDescribeResponse { .. } => "S3ObjectDescribeResponse",
                S::ObjectDescribedRequest { .. } => "S3ObjectDescribedRequest",
                S::ObjectDescribedResponse { .. } => "S3ObjectDescribedResponse",
                S::BucketFieldsSetRequest { .. } => "S3BucketFieldsSetRequest",
                S::BucketFieldsSetResponse { .. } => "S3BucketFieldsSetResponse",
                S::BucketTransferSetRequest { .. } => "S3BucketTransferSetRequest",
                S::BucketTransferSetResponse { .. } => "S3BucketTransferSetResponse",
                S::TransferListRequest { .. } => "S3TransferListRequest",
                S::TransferListResponse { .. } => "S3TransferListResponse",
                S::BucketSumsRequest { .. } => "S3BucketSumsRequest",
                S::BucketSumsResponse { .. } => "S3BucketSumsResponse",
                S::BucketNamingSetRequest { .. } => "S3BucketNamingSetRequest",
                S::BucketNamingSetResponse { .. } => "S3BucketNamingSetResponse",
                S::BucketKeepingGetRequest { .. } => "S3BucketKeepingGetRequest",
                S::BucketKeepingGetResponse { .. } => "S3BucketKeepingGetResponse",
                S::BucketKeepingSetRequest { .. } => "S3BucketKeepingSetRequest",
                S::BucketKeepingSetResponse { .. } => "S3BucketKeepingSetResponse",
                S::OccupancyRequest { .. } => "S3OccupancyRequest",
                S::OccupancyResponse { .. } => "S3OccupancyResponse",
                S::SpareListRequest { .. } => "S3SpareListRequest",
                S::SpareListResponse { .. } => "S3SpareListResponse",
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
mod access_log_tests;
#[cfg(test)]
mod ready_roles_tests;
#[cfg(test)]
mod unreadable_rights_tests;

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
    ///
    /// `S3BoundRequest` is no shape of its own: a bound request goes by the name
    /// of the one inside it, and this name is left for one bound twice, which
    /// `dispatch::s3` refuses.
    const UNIMPLEMENTED_ON_THE_WIRE: &[&str] = &[
        "MeetingWakeWordRequest",
        "ContainerLogStreamRequest",
        "S3BoundRequest",
    ];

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

    /// The key bundle and its passphrase never reach the frame log (plan
    /// decision P9), neither on the way in nor on the way out.
    #[test]
    fn s3_key_bundle_frames_are_sensitive() {
        use tentaflow_protocol::s3::{S3Payload as P, S3Secret};
        let id = || "i1".to_string();
        for body in [
            P::KeyBundleExportRequest {
                instance_id: id(),
                passphrase: S3Secret::new("correct horse battery"),
            },
            P::KeyBundleExportResponse {
                instance_id: id(),
                bundle: "sealed".into(),
                key_ids: vec![],
            },
            P::KeyBundleImportRequest {
                instance_id: id(),
                bundle: "sealed".into(),
                passphrase: S3Secret::new("correct horse battery"),
            },
            P::KeyBundleImportResponse {
                instance_id: id(),
                source_instance_id: id(),
                imported: vec![],
                replaced: vec![],
                already_present: vec![],
                ignored_sts: vec![],
                sts_key_id: "sts-1".into(),
            },
            P::RemovedInstanceKeysExportRequest {
                instance_id: id(),
                passphrase: S3Secret::new("correct horse battery"),
            },
            P::RemovedInstanceKeysExportResponse {
                instance_id: id(),
                bundle: "sealed".into(),
                key_ids: vec![],
            },
        ] {
            assert!(is_sensitive_variant(&MessageBody::S3Body(body)));
        }
        assert!(!is_sensitive_variant(&MessageBody::S3Body(
            P::StsRotateRequest { instance_id: id() }
        )));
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
        assert!(check_account(&MessageBody::ModelListRequest, &ctx).is_err());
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
        assert!(check_account(&MessageBody::ModelListRequest, &ctx).is_err());
        if let SessionAuth::UserSession { role, .. } = &mut ctx.session {
            *role = Some("user".into());
        }
        assert!(check_account(&MessageBody::ModelListRequest, &ctx).is_ok());
        ctx.state.db.write().unwrap().execute(
            "UPDATE user_accounts SET password_hash = '!synced-account-no-local-password!', must_change_password = 1 WHERE id = ?1", [&id],
        ).unwrap();
        assert!(check_account(&MessageBody::ModelListRequest, &ctx).is_err());
        crate::code_studio::remote_proxy::with_remote_origin(
            "verified-test-assertion".into(),
            async {
                assert!(check_account(&MessageBody::ModelListRequest, &ctx).is_ok());
            },
        )
        .await;
        if let SessionAuth::UserSession { role, .. } = &mut ctx.session {
            *role = Some("password_change_required".into());
        }
        crate::code_studio::remote_proxy::with_remote_origin(
            "verified-test-assertion".into(),
            async {
                assert!(check_account(&MessageBody::ModelListRequest, &ctx).is_err());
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

    /// A delegated task and the answer to it come with the sources they were made from. Their
    /// person reads them while those are open, also in the list and in its search, and an
    /// administrator learns only that the run was there. What a person asked for stays visible.
    #[tokio::test]
    async fn agent_runs_hold_back_what_was_made_from_closed_sources() {
        use crate::compliance::governance::excerpts::tests::{project, restore, withdraw};
        use crate::flow_engine::node_adapter::test_support::stub_ctx;
        use crate::project_studio::citations::DocumentAccess;
        use serde_json::{json, Value};
        use tentaflow_protocol::{AgentRunDetailRequest, AgentRunsListRequest, AgentsPayload};

        let root = tempfile::tempdir().unwrap();
        let state = state::AppState::for_test();
        let account = *uuid::Uuid::new_v4().as_bytes();
        let user = uuid::Uuid::from_bytes(account).to_string();
        let org = crate::services::org::DEFAULT_ORG_ID;
        let source = project(root.path(), org, &user);
        let mut run = stub_ctx();
        run.user_id = Some(user.clone());
        run.excerpts().quote_parts(
            &run,
            &[format!("project:{source}")].into(),
            "private passage",
            Vec::new(),
        );
        let grant = DocumentAccess::for_run(&run.settle, None, Some(&user))
            .unwrap()
            .unwrap();
        state
            .db
            .write()
            .unwrap()
            .execute(
                r#"INSERT INTO agent_runs (id, agent_id, parent_run_id, user_id, status, prompt,
                       result, exit_reason, run_log, document_access) VALUES
                   ('own', 'boss', NULL, ?1, 'completed', 'my question', 'private answer',
                       'final_response', NULL, ?2),
                   ('child', 'helper', 'own', ?1, 'completed', 'private task', 'private summary',
                       'final_response', NULL, ?2),
                   ('failed', 'helper', 'own', ?1, 'failed', 'private task', NULL,
                       'error:private words',
                       '[{"kind":"agent_router","routing":{"selected":"x","reason":"private"}}]',
                       ?2),
                   ('old', 'helper', 'own', ?1, 'completed', 'private task', 'private summary',
                       'final_response', NULL, '{}')"#,
                [&user, &grant],
            )
            .unwrap();
        let ask = |request: AgentsPayload, ctx: &HandlerContext| {
            let ctx = ctx.clone();
            async move {
                let (resp, is_err) = dispatch(&MessageBody::AgentsBody(request), &ctx).await;
                assert!(!is_err);
                let json = match resp {
                    MessageBody::AgentsBody(AgentsPayload::RunDetailResponse(r)) => r.run_json,
                    MessageBody::AgentsBody(AgentsPayload::RunsListResponse(r)) => r.runs_json,
                    other => panic!("expected runs, got {other:?}"),
                };
                serde_json::from_str::<Value>(&json).unwrap()
            }
        };
        // Every run by its id, first as the list has it and then as its details do.
        let shown = |ctx: &HandlerContext| {
            let ctx = ctx.clone();
            async move {
                let all = AgentsPayload::RunsListRequest(AgentRunsListRequest {
                    agent_id: None,
                    status: None,
                    parent_run_id: None,
                });
                let mut runs = std::collections::BTreeMap::new();
                for row in ask(all, &ctx).await.as_array().unwrap() {
                    let run_id = row["id"].as_str().unwrap().to_owned();
                    let detail = AgentsPayload::RunDetailRequest(AgentRunDetailRequest {
                        run_id: run_id.clone(),
                    });
                    runs.insert(run_id, (row.clone(), ask(detail, &ctx).await));
                }
                assert_eq!(runs.len(), 4);
                runs
            }
        };
        let person = agents_ctx("user", account, state.clone());
        let admin = agents_ctx("admin", seeded_admin_bytes(), state.clone());

        let open = shown(&person).await;
        for id in ["child", "failed"] {
            let (row, detail) = &open[id];
            assert_eq!(row["prompt_excerpt"], "private task");
            assert_eq!(detail["prompt"], "private task");
            assert!(row.get("prompt_withheld").is_none());
        }
        assert_eq!(open["child"].1["result"], "private summary");
        assert_eq!(open["failed"].0["exit_reason"], "error:private words");
        assert_eq!(open["old"].0["prompt_withheld"], "unrecorded");
        assert_eq!(open["old"].1["result_withheld"], "unrecorded");

        withdraw(&source, &user);
        for (ctx, reason, old) in [
            (&person, "no_access", "unrecorded"),
            (&admin, "other_person", "other_person"),
        ] {
            let closed = shown(ctx).await;
            for (id, (row, detail)) in &closed {
                assert!(!row.to_string().contains("private"), "{id}: {row}");
                assert!(!detail.to_string().contains("private"), "{id}: {detail}");
                let withheld = match id.as_str() {
                    "own" => Value::Null,
                    "old" => json!(old),
                    _ => json!(reason),
                };
                assert_eq!(row["prompt_withheld"], withheld, "{id}");
                assert_eq!(detail["prompt_withheld"], withheld, "{id}");
            }
            assert_eq!(closed["own"].0["prompt_excerpt"], "my question");
            assert_eq!(closed["own"].1["prompt"], "my question");
            assert_eq!(closed["own"].1["result_withheld"], reason);
            assert_eq!(closed["failed"].0["status"], "failed");
            assert_eq!(closed["failed"].0["exit_reason"], "error");
        }

        restore(&source, &user);
        assert_eq!(shown(&person).await["child"].1["result"], "private summary");
        std::mem::forget(root);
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
}
