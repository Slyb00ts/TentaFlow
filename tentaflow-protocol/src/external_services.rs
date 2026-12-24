// ===== File: tentaflow-protocol/src/external_services.rs - wire types of the external service list =====
//
// An external service is a foreign HTTP system (REST or SOAP) an administrator
// allowed the flows of the organization to call. One inner enum, so the whole family uses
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
    /// Only for SOAP: the user name and the password stand inside the message
    /// (WS-Security). `digest` sends a one-time proof of the password instead
    /// of the password itself.
    MessagePassword {
        username: String,
        #[serde(default)]
        digest: bool,
    },
}

/// What makes a service a SOAP service.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct ExternalServiceSoap {
    /// Where the WSDL was read from; empty = from a file.
    #[serde(default)]
    pub wsdl_url: String,
    /// Which loaded description the service uses. Its files stay on the server.
    pub description: String,
    /// The port of the description that is called.
    pub port: String,
    /// Put the WS-Addressing headers into every message.
    #[serde(default)]
    pub addressing: bool,
    /// Say in every message when it was made and how long it is good for.
    #[serde(default)]
    pub timestamp: bool,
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
    /// Set for a SOAP service; its address is then the one of the port.
    #[serde(default)]
    pub soap: Option<ExternalServiceSoap>,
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
    /// A SOAP service: a block chooses an operation instead of a path.
    #[serde(default)]
    pub soap: bool,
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

/// One value of a call or of an answer, as the description of the service has it.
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
    /// The only values the service takes, if it names them.
    #[serde(default)]
    pub choices: Vec<String>,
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
    /// `form`, `soap` or `other`, which the block cannot send.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub body_fields: Vec<ExternalServiceField>,
    #[serde(default)]
    pub answer: Vec<ExternalServiceField>,
    /// Name of a SOAP operation; empty for any other call.
    #[serde(default)]
    pub operation: String,
}

/// A file with a description, as a person uploads it: WSDL, a ZIP with a WSDL
/// and its XSD files, or OpenAPI.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ExternalServiceFile {
    pub name: String,
    pub content_base64: String,
}

/// What a description says about a service, before anything is saved.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct ExternalServiceDescription {
    /// `soap` or `rest`.
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub doc: String,
    /// Address the service is called at; empty when the description has none
    /// that can be used.
    #[serde(default)]
    pub base_url: String,
    /// Where the description was read from; empty = from a file.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub operations: u32,
    /// For SOAP: name of the loaded description, for `ExternalServiceSoap`.
    #[serde(default)]
    pub soap_description: String,
    /// For SOAP: the ways in; the first is the one to use when nobody chooses.
    #[serde(default)]
    pub ports: Vec<ExternalServicePort>,
}

/// One address of a SOAP service and what it asks of its callers.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct ExternalServicePort {
    pub port: String,
    #[serde(default)]
    pub address: String,
    /// `1.1` or `1.2`.
    pub version: String,
    #[serde(default)]
    pub operations: u32,
    /// Operations of a kind that is not called.
    #[serde(default)]
    pub skipped: Vec<String>,
    #[serde(default)]
    pub addressing: bool,
    #[serde(default)]
    pub timestamp: bool,
    /// The password inside the message: `text`, `digest` or empty.
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub signature: bool,
    #[serde(default)]
    pub encryption: bool,
    /// Demands nobody here can meet, by their technical names.
    #[serde(default)]
    pub other: Vec<String>,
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
    /// Reads the description at `address`, or the one in `file`, and says what
    /// it is. `login` is used only at the address itself; `service_id` lends
    /// the stored secret when `secret` is absent.
    LoadRequest {
        #[serde(default)]
        service_id: Option<String>,
        #[serde(default)]
        address: String,
        #[serde(default)]
        file: Option<ExternalServiceFile>,
        #[serde(default)]
        internal_network: bool,
        #[serde(default)]
        login: ExternalServiceLogin,
        #[serde(default)]
        secret: Option<ExternalServiceSecret>,
        #[serde(default)]
        ca_pem: String,
    },
    LoadResponse {
        description: ExternalServiceDescription,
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
