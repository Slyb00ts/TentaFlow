// ===== File: external_services/openapi.rs - the calls a service offers, read from its OpenAPI description =====
//
// The description comes from the address in the service settings or from a file
// the author of a flow has. Either way it only fills a block in: where the call
// goes and how it logs in stays in the settings, whatever the document says.

use std::sync::Arc;
use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::Method;
use tentaflow_protocol::{ExternalServiceField, ExternalServiceLogin, ExternalServiceOperation};
use url::Url;

use super::client::{self, Answer, Call, CallError, Fault};
use super::model::MAX_RESPONSE_KIB;
use super::{ExternalServices, OpenError, Service};
use crate::auth::acl::Principal;
use crate::project_studio::api_operations::{parse_operations, Operation, SpecBody, SpecField};

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Why there is no list to choose from. The text is a code the console words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OperationsError {
    #[error("external_service.openapi_denied")]
    Denied,
    /// The service cannot be used at all: gone, switched off, without a login.
    #[error("external_service.openapi_closed")]
    Closed,
    /// Neither a file nor an address in the settings.
    #[error("external_service.openapi_missing")]
    Missing,
    #[error("external_service.openapi_fetch:{}", .0.code())]
    Fetch(Fault),
    #[error("external_service.openapi_fetch:status")]
    Status,
    #[error("external_service.openapi_invalid")]
    Invalid,
    /// The files of a SOAP service are gone; an administrator loads them again.
    #[error("external_service.soap_description")]
    NoFiles,
}

impl ExternalServices {
    /// Title of the description and its calls, in the order of their paths. A
    /// SOAP service has one description, the one in its settings.
    pub async fn operations(
        self: &Arc<Self>,
        org_id: &str,
        service_id: &str,
        principal: &Principal,
        file: Option<String>,
    ) -> Result<(String, Vec<ExternalServiceOperation>), OperationsError> {
        let this = self.clone();
        let (org, id, principal) = (
            org_id.to_string(),
            service_id.to_string(),
            principal.clone(),
        );
        let service = tokio::task::spawn_blocking(move || this.open(&org, &id, Some(&principal)))
            .await
            .unwrap_or(Err(OpenError::Unavailable))
            .map_err(|error| match error {
                OpenError::Denied | OpenError::NotFound => OperationsError::Denied,
                _ => OperationsError::Closed,
            })?;
        if service.form.soap.is_some() {
            let this = self.clone();
            let title = service.form.name.clone();
            return tokio::task::spawn_blocking(move || this.soap_operations(&service))
                .await
                .ok()
                .flatten()
                .map(|operations| (title, operations))
                .ok_or(OperationsError::NoFiles);
        }
        let document = match file {
            Some(text) => text.into_bytes(),
            None => self.fetch_description(&service).await?,
        };
        let (base, login) = (service.form.base_url, service.form.login);
        // A large document takes a while to read.
        tokio::task::spawn_blocking(move || {
            let read = parse_operations(&document).map_err(|_| OperationsError::Invalid)?;
            let calls = read
                .list
                .into_iter()
                .filter(|call| !matches!(call.method.as_str(), "OPTIONS" | "TRACE"))
                .map(|call| wire(call, &login, &base, &read.server_path))
                .collect();
            Ok((read.title, calls))
        })
        .await
        .unwrap_or(Err(OperationsError::Invalid))
    }

    async fn fetch_description(&self, service: &Service) -> Result<Vec<u8>, OperationsError> {
        if service.form.openapi_url.is_empty() {
            return Err(OperationsError::Missing);
        }
        let url = Url::parse(&service.form.openapi_url)
            .map_err(|_| OperationsError::Fetch(Fault::Path))?;
        let answer = self
            .fetch(service, url)
            .await
            .map_err(|error| OperationsError::Fetch(error.fault))?;
        match answer.status.as_u16() {
            401 | 403 => Err(OperationsError::Fetch(Fault::Login)),
            _ if answer.status.is_success() => Ok(answer.body),
            _ => Err(OperationsError::Status),
        }
    }

    /// Gets a file that describes the service, under the same rules as any call,
    /// only from the root of its own server. Another server gets no login.
    pub(super) async fn fetch(&self, service: &Service, url: Url) -> Result<Answer, CallError> {
        let base = Url::parse(&service.form.base_url).map_err(|_| Fault::Path)?;
        let mut source = service.clone();
        if url.origin() != base.origin() {
            source.form.login = ExternalServiceLogin::None;
            source.secret = None;
        }
        source.form.base_url = url.origin().ascii_serialization();
        source.form.max_response_kib = MAX_RESPONSE_KIB;
        let call = Call {
            method: Method::GET,
            url,
            headers: HeaderMap::new(),
            body: None,
            timeout: FETCH_TIMEOUT,
        };
        client::exchange(&source, &self.tokens, &call).await
    }
}

/// The path of a call below the address in the settings. When the address lies
/// on the way to the server of the document, the rest of that way is added;
/// otherwise the address stands for the server, as behind a gateway.
fn below_address(base: &str, server_path: &str, path: &str) -> String {
    let base = Url::parse(base).map(|url| url.path().trim_end_matches('/').to_string());
    let full = format!("{server_path}{path}");
    match base
        .ok()
        .and_then(|base| full.strip_prefix(&base).map(str::to_string))
    {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => rest,
        _ => path.to_string(),
    }
}

fn wire(
    mut call: Operation,
    login: &ExternalServiceLogin,
    base: &str,
    server_path: &str,
) -> ExternalServiceOperation {
    // Documents list the key and the content type as parameters too. The first
    // comes from the settings, the second from the choice of the body.
    call.headers.retain(|header| {
        client::message_header(login, &header.name, "").is_ok()
            && !["accept", "content-type"].contains(&header.name.to_ascii_lowercase().as_str())
    });
    let fields = |fields: Vec<SpecField>| {
        fields
            .into_iter()
            .map(|field| ExternalServiceField {
                name: field.name,
                kind: field.kind,
                required: field.required,
                description: field.description,
                choices: Vec::new(),
            })
            .collect()
    };
    ExternalServiceOperation {
        path: below_address(base, server_path, &call.path),
        method: call.method,
        summary: call.summary,
        path_params: fields(call.path_params),
        query: fields(call.query),
        headers: fields(call.headers),
        body: match call.body {
            SpecBody::None => "none",
            SpecBody::Json => "json",
            SpecBody::JsonWhole => "json_whole",
            SpecBody::Form => "form",
            SpecBody::Other => "other",
        }
        .into(),
        body_fields: fields(call.body_fields),
        answer: fields(call.answer),
        operation: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_lies_below_the_address_the_administrator_entered() {
        for (base, server, path, expected) in [
            ("https://a.example", "/api/v2", "/x", "/api/v2/x"),
            ("https://a.example/api", "/api/v2", "/x", "/v2/x"),
            ("https://a.example/api/v2", "/api/v2", "/x", "/x"),
            ("https://a.example/api/v2", "", "/x", "/x"),
            ("https://a.example/api", "/apiary", "/x", "/x"),
            ("https://brama.example/rejestr", "/api/v2", "/x", "/x"),
        ] {
            assert_eq!(
                below_address(base, server, path),
                expected,
                "{base} {server}"
            );
        }
    }
}
