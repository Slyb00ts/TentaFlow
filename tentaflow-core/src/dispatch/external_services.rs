// ===== File: dispatch/external_services.rs - console requests of the external service list =====
//
// Only an administrator changes a service. How it is set up is also shown to
// whoever may read the settings of the node, without its secrets, which no
// answer holds. A flow author gets the names and addresses of the services they
// may use.
//
// An error carries a stable `external_service.<code>`; the console says it in
// the user's language.

use std::sync::Arc;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    ExternalServiceDetail, ExternalServicePayload, MessageBody, ProtocolError, ProtocolErrorCode,
    SessionAuth,
};

use super::handlers::user_id_to_uuid;
use super::{read_rights, HandlerContext, SessionAuthKind};
use crate::auth::acl::Principal;
use crate::auth::ready_roles::right;
use crate::external_services::load::{Access, LoadError, Source};
use crate::external_services::{ExternalServices, SaveError};

fn services(ctx: &HandlerContext) -> Result<Arc<ExternalServices>, ProtocolError> {
    let dispatcher = ctx.state.router.flow_dispatcher();
    dispatcher
        .and_then(|dispatcher| dispatcher.external_services())
        .ok_or_else(|| ProtocolError::internal("external_service.unavailable"))
}

/// Writes a service that came from another server in a config bundle.
pub(super) async fn bring(
    ctx: &HandlerContext,
    item: &crate::services::config_bundle::items::Item,
    user_id: &str,
) -> Result<(), ProtocolError> {
    let org = ctx.org_context.as_ref().map(|org| org.org_id.clone());
    let org = org.ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    let form = serde_json::from_value(item.data.clone())
        .map_err(|error| ProtocolError::bad_request(format!("import.unreadable: {error}")))?;
    let files = item.data[crate::services::config_bundle::items::SERVICE_FILES].as_str();
    let files = files.map(str::to_string);
    let (services, id, user_id) = (services(ctx)?, item.key.clone(), user_id.to_string());
    blocking(move || services.bring(&org, &id, form, files, &user_id)).await
}

/// Whoever is signed in, as the rights to a service see them.
pub(super) fn session_principal(ctx: &HandlerContext) -> Result<Principal, ProtocolError> {
    match &ctx.session {
        SessionAuth::UserSession { user_id, role } => Ok(Principal::User {
            user_id: user_id_to_uuid(user_id),
            role: role.clone().unwrap_or_default(),
        }),
        _ => Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "this operation requires a logged-in user session",
        )),
    }
}

fn refusal(error: SaveError) -> ProtocolError {
    let code = match &error {
        SaveError::Form(_) => ProtocolErrorCode::BadRequest,
        SaveError::NameTaken | SaveError::Changed | SaveError::IdTaken => {
            ProtocolErrorCode::Conflict
        }
        SaveError::NotFound => ProtocolErrorCode::NotFound,
        SaveError::Db(cause) => {
            tracing::warn!("external services: {cause:#}");
            ProtocolErrorCode::Internal
        }
    };
    ProtocolError::new(code, error.to_string())
}

fn not_loaded(error: LoadError) -> ProtocolError {
    match error {
        LoadError::Settings(error) => refusal(error),
        other => ProtocolError::bad_request(other.to_string()),
    }
}

/// Runs database work off the async worker.
async fn blocking<T, F>(work: F) -> Result<T, ProtocolError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, SaveError> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| refusal(SaveError::Db(error.into())))?
        .map_err(refusal)
}

fn detail(
    services: &ExternalServices,
    org: &str,
    service_id: &str,
) -> Result<ExternalServiceDetail, SaveError> {
    services.detail(org, service_id)?.ok_or(SaveError::NotFound)
}

#[handler(variant = "ExternalServiceBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn external_services_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    use ExternalServicePayload as P;
    let MessageBody::ExternalServiceBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected ExternalServiceBody"));
    };
    let principal = session_principal(ctx)?;
    let Principal::User { user_id, .. } = &principal else {
        return Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "a person is required",
        ));
    };
    let user_id = user_id.clone();
    let org = ctx
        .org_context
        .as_ref()
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))?
        .org_id
        .clone();
    let services = services(ctx)?;
    let admin = SessionAuthKind::Admin.session_satisfies(&ctx.session);
    let reader = read_rights::may_read(ctx, right::SYSTEM_READ);
    let open = match payload {
        P::ListRequest {} | P::OperationsRequest { .. } => true,
        P::GetRequest { .. } => reader,
        _ => admin,
    };
    if !open {
        return Err(super::no_right("external_service.admin_only"));
    }
    let mut secrets_changed = false;
    let answer = match payload.clone() {
        P::ListRequest {} => {
            blocking(move || {
                Ok(P::ListResponse {
                    services: services.list(&org, (!reader).then_some(&principal))?,
                })
            })
            .await?
        }
        P::GetRequest { service_id } => {
            blocking(move || {
                Ok(P::GetResponse {
                    service: detail(&services, &org, &service_id)?,
                })
            })
            .await?
        }
        P::SaveRequest {
            service_id,
            expected_updated_at_ms,
            form,
            secret,
        } => {
            secrets_changed = secret.is_some();
            blocking(move || {
                let id = services.save(
                    &org,
                    service_id.as_deref(),
                    expected_updated_at_ms,
                    form,
                    secret.as_ref().map(|secret| secret.0.as_str()),
                    &user_id,
                )?;
                Ok(P::SaveResponse {
                    service: detail(&services, &org, &id)?,
                })
            })
            .await?
        }
        P::DeleteRequest { service_id } => {
            blocking(move || {
                if !services.delete(&org, &service_id, &user_id)? {
                    return Err(SaveError::NotFound);
                }
                Ok(P::DeleteResponse {})
            })
            .await?
        }
        P::CheckRequest {
            service_id,
            form,
            secret,
        } => P::CheckResponse {
            check: services
                .check(&org, service_id, form, secret.map(|secret| secret.0))
                .await
                .map_err(refusal)?,
        },
        P::AccessSetRequest {
            service_id,
            allowed,
        } => {
            blocking(move || {
                let allowed = services.set_allowed(&org, &service_id, &allowed, &user_id)?;
                Ok(P::AccessSetResponse { allowed })
            })
            .await?
        }
        P::SubjectSearchRequest { query } => {
            blocking(move || {
                Ok(P::SubjectSearchResponse {
                    subjects: services.find_subjects(&org, &query)?,
                })
            })
            .await?
        }
        P::OperationsRequest { service_id, file } => {
            let (title, operations) = services
                .operations(&org, &service_id, &principal, file)
                .await
                .map_err(|error| ProtocolError::bad_request(error.to_string()))?;
            P::OperationsResponse { title, operations }
        }
        P::LoadRequest {
            service_id,
            address,
            file,
            internal_network,
            login,
            secret,
            ca_pem,
        } => {
            let source = match file {
                Some(file) => Source::File {
                    name: file.name,
                    content_base64: file.content_base64,
                },
                None => Source::Address(address),
            };
            let access = Access {
                service_id,
                internal_network,
                login,
                secret: secret.map(|secret| secret.0),
                ca_pem,
            };
            let loaded = services.load_description(&org, source, access).await;
            P::LoadResponse {
                description: loaded.map_err(not_loaded)?,
            }
        }
        P::ListResponse { .. }
        | P::GetResponse { .. }
        | P::SaveResponse { .. }
        | P::DeleteResponse {}
        | P::CheckResponse { .. }
        | P::AccessSetResponse { .. }
        | P::SubjectSearchResponse { .. }
        | P::OperationsResponse { .. }
        | P::LoadResponse { .. } => {
            return Err(ProtocolError::bad_request(
                "response variant cannot be sent as a request",
            ));
        }
    };
    if secrets_changed {
        super::bus::push_shared_secrets(ctx);
    }
    Ok(MessageBody::ExternalServiceBody(answer))
}

/// `dispatch::find` keys the registry by the name of the request inside the
/// family, so each one needs its own entry.
macro_rules! register {
    ($variant:literal, $auth:ident, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::$auth,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_external_services_dispatch,
            }
        }
    };
}

register!(
    "ExternalServiceListRequest",
    UserSession,
    "tentaflow_ws_handler_external_service_list"
);
register!(
    "ExternalServiceGetRequest",
    UserSession,
    "tentaflow_ws_handler_external_service_get"
);
register!(
    "ExternalServiceSaveRequest",
    Admin,
    "tentaflow_ws_handler_external_service_save"
);
register!(
    "ExternalServiceDeleteRequest",
    Admin,
    "tentaflow_ws_handler_external_service_delete"
);
register!(
    "ExternalServiceCheckRequest",
    Admin,
    "tentaflow_ws_handler_external_service_check"
);
register!(
    "ExternalServiceAccessSetRequest",
    Admin,
    "tentaflow_ws_handler_external_service_access_set"
);
register!(
    "ExternalServiceSubjectSearchRequest",
    Admin,
    "tentaflow_ws_handler_external_service_subject_search"
);
register!(
    "ExternalServiceOperationsRequest",
    UserSession,
    "tentaflow_ws_handler_external_service_operations"
);
register!(
    "ExternalServiceLoadRequest",
    Admin,
    "tentaflow_ws_handler_external_service_load"
);

#[cfg(test)]
#[path = "external_services_tests.rs"]
mod tests;
