// ===== File: tentaflow-protocol/src/external_services.rs - wire types of the external service list =====
//
// An external service is a foreign HTTP system an administrator allowed the
// flows of the organization to call. One inner enum, so the whole family uses
// one `MessageBody` variant.
//
// Append-only: new variants go at the END of `ExternalServicePayload`, new
// struct fields carry `#[serde(default)]`.
//
// No answer carries a secret: a request may write one, a detail only says
// whether it is set.

use serde::{Deserialize, Serialize};

/// A secret on its way to the server. `Debug` never shows it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(transparent)]
pub struct ExternalServiceSecret(pub String);

impl std::fmt::Debug for ExternalServiceSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExternalServiceSecret(<redacted>)")
    }
}

/// How the service lets a caller in. Everything here is readable; the secret
/// that goes with a method travels apart from it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum ExternalServiceLogin {
    #[default]
    None,
    /// The key goes in a header the service names.
    HeaderKey {
        header: String,
    },
    Password {
        username: String,
    },
    /// A fixed token: `Authorization: Bearer ...`.
    Bearer,
    /// OAuth2 client credentials: the node asks `token_url` for a token.
    ClientCredentials {
        token_url: String,
        client_id: String,
        #[serde(default)]
        scope: String,
        /// Send the client id and secret in the form instead of the
        /// `Authorization` header; some servers accept only this.
        #[serde(default)]
        secret_in_form: bool,
    },
}

/// What an administrator edits.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct ExternalServiceForm {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub base_url: String,
    /// Consent for an address inside the organization's own network.
    #[serde(default)]
    pub internal_network: bool,
    #[serde(default)]
    pub login: ExternalServiceLogin,
    /// PEM of the certificate authority that signed the service's certificate;
    /// trusted for this service only.
    #[serde(default)]
    pub ca_pem: String,
    /// Address the connection check asks for; empty = the base address.
    #[serde(default)]
    pub check_path: String,
    /// Largest accepted answer, in KiB; 0 = the default.
    #[serde(default)]
    pub max_response_kib: u32,
    /// Address of this installation as the service sees it, for answers the
    /// service sends back later; empty = the address from the settings.
    #[serde(default)]
    pub callback_base_url: String,
    /// Where the service publishes its OpenAPI description; empty = nowhere.
    #[serde(default)]
    pub openapi_url: String,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceSummary {
    pub service_id: String,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub enabled: bool,
    /// The login method needs a secret and none is stored on this node.
    #[serde(default)]
    pub secret_missing: bool,
    /// The service publishes its OpenAPI description.
    #[serde(default)]
    pub has_openapi: bool,
}

/// Who may use the service in a flow.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceSubject {
    /// `user`, `group` or `api_key`.
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceDetail {
    pub service_id: String,
    pub form: ExternalServiceForm,
    /// Sent back with a save, which is refused when the service changed since.
    pub updated_at_ms: i64,
    #[serde(default)]
    pub secret_set: bool,
    #[serde(default)]
    pub secret_missing: bool,
    #[serde(default)]
    pub allowed: Vec<ExternalServiceSubject>,
    /// Names of the flows that call the service.
    #[serde(default)]
    pub used_by: Vec<String>,
}

/// What the connection check found. `outcome` is `ok`, `name`, `network`,
/// `address`, `certificate`, `login`, `timeout`, `redirect`, `too_large`,
/// `status` or `protocol`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceCheck {
    pub outcome: String,
    /// HTTP status, 0 when the service did not answer.
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub duration_ms: u64,
}

/// One value of a call or of an answer, as an OpenAPI document describes it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceField {
    /// Dotted for a field inside an object.
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: String,
}

/// One call the service offers, ready to fill a block in.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceOperation {
    pub method: String,
    /// Below the address of the service.
    pub path: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub path_params: Vec<ExternalServiceField>,
    #[serde(default)]
    pub query: Vec<ExternalServiceField>,
    #[serde(default)]
    pub headers: Vec<ExternalServiceField>,
    /// `none`, `json` (named fields), `json_whole` (a list or a plain value),
    /// `form` or `other`, which the block cannot send.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub body_fields: Vec<ExternalServiceField>,
    #[serde(default)]
    pub answer: Vec<ExternalServiceField>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ExternalServicePayload {
    /// The services the caller may use; an administrator gets all of them.
    ListRequest {},
    ListResponse {
        services: Vec<ExternalServiceSummary>,
    },
    GetRequest {
        service_id: String,
    },
    GetResponse {
        service: ExternalServiceDetail,
    },
    /// Creates (`service_id` absent) or replaces the configuration. `secret`
    /// absent keeps the stored one.
    SaveRequest {
        #[serde(default)]
        service_id: Option<String>,
        #[serde(default)]
        expected_updated_at_ms: i64,
        form: ExternalServiceForm,
        #[serde(default)]
        secret: Option<ExternalServiceSecret>,
    },
    SaveResponse {
        service: ExternalServiceDetail,
    },
    DeleteRequest {
        service_id: String,
    },
    DeleteResponse {},
    /// Checks the form as it stands on the screen, before it is saved.
    /// `service_id` lends the stored secret when `secret` is absent.
    CheckRequest {
        #[serde(default)]
        service_id: Option<String>,
        form: ExternalServiceForm,
        #[serde(default)]
        secret: Option<ExternalServiceSecret>,
    },
    CheckResponse {
        check: ExternalServiceCheck,
    },
    /// Replaces the whole list of who may use the service.
    AccessSetRequest {
        service_id: String,
        allowed: Vec<ExternalServiceSubject>,
    },
    AccessSetResponse {
        allowed: Vec<ExternalServiceSubject>,
    },
    /// People, groups and general keys whose name contains `query`.
    SubjectSearchRequest {
        #[serde(default)]
        query: String,
    },
    SubjectSearchResponse {
        subjects: Vec<ExternalServiceSubject>,
    },
    /// The calls of a service the caller may use, read from `file` (the text of
    /// an OpenAPI document) or from the address in the service settings.
    OperationsRequest {
        service_id: String,
        #[serde(default)]
        file: Option<String>,
    },
    OperationsResponse {
        title: String,
        operations: Vec<ExternalServiceOperation>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_shows_in_debug_output() {
        let request = ExternalServicePayload::SaveRequest {
            service_id: None,
            expected_updated_at_ms: 0,
            form: ExternalServiceForm::default(),
            secret: Some(ExternalServiceSecret("hunter2-hunter2".into())),
        };
        assert!(!format!("{request:?}").contains("hunter2"));
    }
}
