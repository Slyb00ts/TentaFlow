// ===== File: external_services/load.rs - what a person adding a service has: an address or a file =====
//
// The form of a new service starts with one field. What lies at the address
// decides the rest: a WSDL makes a SOAP service, an OpenAPI document a REST
// one. An address of a SOAP service itself is asked for its description too.
//
// Every file is fetched by the client of the service list, from where the form
// allows and with its login. A description brings no address of its own into
// the settings unless a person saves it there.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use tentaflow_protocol::{
    ExternalServiceDescription, ExternalServiceForm, ExternalServiceLogin, ExternalServicePort,
};
use tentaflow_soap::files::{DescriptionError, Files};
use tentaflow_soap::read::ReadError;
use tentaflow_soap::security::PasswordForm;
use tentaflow_soap::wsdl::{Description, Endpoint};
use url::Url;

use super::client::{charset, Answer, Fault};
use super::model::{self, FormError};
use super::{soap, ExternalServices, SaveError, Service};
use crate::code_studio::redact::{redact_text, redact_url};
use crate::project_studio::api_operations::parse_operations;

/// For every file of a description together.
const LOAD_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_UPLOAD: usize = 8 << 20;
const MAX_FILE_NAME: usize = 200;

/// Why nothing was loaded. The text is a code the console words, with the
/// names it is about after a colon.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error(transparent)]
    Settings(#[from] SaveError),
    #[error("external_service.load_fetch:{}", .0.code())]
    Fetch(Fault),
    #[error("external_service.load_status:{0}")]
    Status(u16),
    /// Something is there, but no description of a service.
    #[error("external_service.load_unknown")]
    Unknown,
    #[error("external_service.{}", code_of(.0))]
    Wsdl(DescriptionError),
}

impl From<FormError> for LoadError {
    fn from(error: FormError) -> Self {
        LoadError::Settings(error.into())
    }
}

/// The names are addresses, and one may carry an access key.
fn code_of(error: &DescriptionError) -> String {
    let named = |code: &str, names: &[String]| {
        let names: Vec<_> = names.iter().map(|name| redact_url(name)).collect();
        format!("{code}:{}", names.join(", "))
    };
    let of_file = |code: &str, file: &String| named(code, std::slice::from_ref(file));
    match error {
        DescriptionError::Read { file, error } => match error {
            ReadError::Dtd => of_file("load_dtd", file),
            ReadError::TooLarge => "load_too_large".into(),
            ReadError::Malformed | ReadError::Encoding => of_file("load_broken", file),
        },
        DescriptionError::NotWsdl => "load_unknown".into(),
        DescriptionError::Wsdl2 => "load_wsdl2".into(),
        DescriptionError::Archive => "load_archive".into(),
        DescriptionError::ManyServices(names) => named("load_many", names),
        DescriptionError::Missing(names) => named("load_missing", names),
        DescriptionError::TooLarge => "load_too_large".into(),
        DescriptionError::NoSoap => "load_no_soap".into(),
        DescriptionError::Invalid(reason) => format!("load_contradiction:{}", redact_text(reason)),
    }
}

/// Where the description is to be read from.
pub enum Source {
    Address(String),
    File {
        name: String,
        content_base64: String,
    },
}

/// How a file may be fetched: the part of the form that is known so far.
pub struct Access {
    /// Lends its stored secret when `secret` is absent.
    pub service_id: Option<String>,
    pub internal_network: bool,
    pub login: ExternalServiceLogin,
    pub secret: Option<String>,
    pub ca_pem: String,
}

enum Found {
    Soap(Files),
    Rest(ExternalServiceDescription),
}

impl ExternalServices {
    /// Reads a description and says what it is. A SOAP one stays in memory, so
    /// the form can be saved with it.
    pub async fn load_description(
        self: &Arc<Self>,
        org_id: &str,
        source: Source,
        access: Access,
    ) -> Result<ExternalServiceDescription, LoadError> {
        let (found, url) = match source {
            Source::File {
                name,
                content_base64,
            } => (
                off_worker(move || uploaded(&name, &content_base64)).await?,
                None,
            ),
            Source::Address(address) => {
                let address = model::description_address(address.trim(), access.internal_network)?;
                let service = self.source_service(org_id, &address, access).await?;
                let found = tokio::time::timeout(LOAD_TIMEOUT, self.look_at(&service, address))
                    .await
                    .map_err(|_| LoadError::Fetch(Fault::Timeout))??;
                (found.0, Some(found.1))
            }
        };
        let files = match found {
            Found::Rest(description) => return Ok(description),
            Found::Soap(files) => files,
        };
        let this = self.clone();
        off_worker(move || this.take(files, url)).await
    }

    /// The server at `address` as a service, for the login and the rules of
    /// the connection.
    async fn source_service(
        self: &Arc<Self>,
        org_id: &str,
        address: &Url,
        access: Access,
    ) -> Result<Service, LoadError> {
        let form = model::check(ExternalServiceForm {
            name: "description".into(),
            base_url: address.origin().ascii_serialization(),
            internal_network: access.internal_network,
            login: match access.login {
                // It goes into messages, and this is none.
                ExternalServiceLogin::MessagePassword { .. } => ExternalServiceLogin::None,
                login => login,
            },
            ca_pem: access.ca_pem,
            ..Default::default()
        })?;
        Ok(self
            .unsaved(org_id, access.service_id, form, access.secret)
            .await?)
    }

    /// Asks the address and, when it only answers for a service, the place
    /// where such a service keeps its description.
    async fn look_at(&self, service: &Service, address: Url) -> Result<(Found, Url), LoadError> {
        let mut places = vec![address.clone()];
        if address.query().is_none() {
            let mut described = address;
            described.set_query(Some("wsdl"));
            places.push(described);
        }
        let mut first = None;
        for place in places {
            let refusal = match self.fetch(service, place.clone()).await {
                // The next place is on the same server.
                Err(error) if error.fault != Fault::Redirect && error.fault != Fault::Protocol => {
                    return Err(LoadError::Fetch(error.fault));
                }
                Err(error) => LoadError::Fetch(error.fault),
                Ok(answer) => match answer.status.as_u16() {
                    401 | 403 => return Err(LoadError::Fetch(Fault::Login)),
                    _ if answer.status.is_success() => {
                        let at = place.clone();
                        match off_worker(move || recognized(at, &answer)).await {
                            Ok(Found::Soap(files)) => {
                                let files = self.follow(service, files).await?;
                                return Ok((Found::Soap(files), place));
                            }
                            Ok(found) => return Ok((found, place)),
                            Err(error) => error,
                        }
                    }
                    status => LoadError::Status(status),
                },
            };
            first.get_or_insert(refusal);
        }
        Err(first.unwrap_or(LoadError::Unknown))
    }

    /// Fetches the files a description refers to, and those they refer to.
    async fn follow(&self, service: &Service, mut files: Files) -> Result<Files, LoadError> {
        while let Some(place) = files.wanted() {
            // The rule for the address of a service holds for its files.
            let allowed = place.scheme() == "https" || service.form.internal_network;
            let answer = match allowed {
                true => self.fetch(service, place.clone()).await.ok(),
                false => None,
            };
            match answer.filter(|answer| answer.status.is_success()) {
                None => files.give_up(&place),
                Some(answer) => {
                    files = off_worker(move || {
                        let charset = charset(&answer.content_type);
                        files
                            .add(place, &answer.body, charset)
                            .map_err(LoadError::Wsdl)?;
                        Ok(files)
                    })
                    .await?;
                }
            }
        }
        Ok(files)
    }

    fn take(
        &self,
        files: Files,
        url: Option<Url>,
    ) -> Result<ExternalServiceDescription, LoadError> {
        let files = files.complete().map_err(LoadError::Wsdl)?;
        let description = Description::read(files).map_err(LoadError::Wsdl)?;
        let packed = soap::pack(files)?;
        let mut shown = described(&description, url.as_ref());
        shown.soap_description = packed.name.clone();
        self.descriptions.keep(packed, Arc::new(description));
        Ok(shown)
    }
}

/// Runs work over a large document off the async worker.
async fn off_worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, LoadError> + Send + 'static,
) -> Result<T, LoadError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| SaveError::Db(error.into()))?
}

fn uploaded(name: &str, content: &str) -> Result<Found, LoadError> {
    if content.len() > MAX_UPLOAD / 3 * 4 + 4 {
        return Err(LoadError::Wsdl(DescriptionError::TooLarge));
    }
    let bytes = BASE64
        .decode(content)
        .map_err(|_| LoadError::Wsdl(DescriptionError::Archive))?;
    let name: String = name.chars().take(MAX_FILE_NAME).collect();
    // A file is what it holds; people save a WSDL as a text file too.
    let named = match name.to_ascii_lowercase().ends_with(".wsdl") {
        true => name,
        false => format!("{name}.wsdl"),
    };
    match Files::uploaded(&named, &bytes) {
        Ok(files) => Ok(Found::Soap(files)),
        Err(error) => rest(&bytes, None).ok_or(LoadError::Wsdl(error)),
    }
}

fn recognized(place: Url, answer: &Answer) -> Result<Found, LoadError> {
    let kind = answer.content_type.to_ascii_lowercase();
    match Files::at(place.clone(), &answer.body, charset(&answer.content_type)) {
        Ok(files) => Ok(Found::Soap(files)),
        Err(error) => rest(&answer.body, Some(&place)).ok_or(match error {
            // The page a service shows to people.
            DescriptionError::Read { .. } if !kind.contains("xml") => LoadError::Unknown,
            error => LoadError::Wsdl(error),
        }),
    }
}

/// The document as an OpenAPI description, if it is one.
fn rest(document: &[u8], place: Option<&Url>) -> Option<Found> {
    let read = parse_operations(document).ok()?;
    Some(Found::Rest(ExternalServiceDescription {
        kind: model::KIND_REST.into(),
        name: read.title,
        base_url: place.map_or(String::new(), |place| {
            format!(
                "{}{}",
                place.origin().ascii_serialization(),
                read.server_path
            )
        }),
        url: place.map_or(String::new(), Url::to_string),
        operations: read.list.len() as u32,
        ..Default::default()
    }))
}

fn described(description: &Description, url: Option<&Url>) -> ExternalServiceDescription {
    let default = description.endpoint("");
    let first = default.into_iter();
    let others = description
        .endpoints
        .iter()
        .filter(|endpoint| default.is_some_and(|default| default.port != endpoint.port));
    let ports: Vec<_> = first
        .chain(others)
        .map(|endpoint| port(endpoint, url))
        .collect();
    ExternalServiceDescription {
        kind: model::KIND_SOAP.into(),
        name: default.map_or(String::new(), |endpoint| endpoint.service.clone()),
        doc: default.map_or(String::new(), |endpoint| endpoint.doc.clone()),
        base_url: ports
            .first()
            .map_or(String::new(), |port| port.address.clone()),
        url: url.map_or(String::new(), Url::to_string),
        operations: ports.first().map_or(0, |port| port.operations),
        soap_description: String::new(),
        ports,
    }
}

fn port(endpoint: &Endpoint, url: Option<&Url>) -> ExternalServicePort {
    let needs = &endpoint.needs;
    ExternalServicePort {
        port: endpoint.port.clone(),
        address: address(&endpoint.address, url),
        version: endpoint.version.number().into(),
        operations: endpoint.operations.len() as u32,
        skipped: endpoint.skipped.clone(),
        addressing: needs.addressing,
        timestamp: needs.timestamp,
        password: match needs.password {
            None => "",
            Some(PasswordForm::Text) => "text",
            Some(PasswordForm::Digest) => "digest",
        }
        .into(),
        signature: needs.signature,
        encryption: needs.encryption,
        other: needs.other.clone(),
    }
}

/// Where the port is called. A service behind another server often describes
/// itself by a name only its own network knows; when its description was read
/// under the same path elsewhere, the service is there too.
fn address(described: &str, url: Option<&Url>) -> String {
    let at = Url::parse(described).ok();
    let same_path = |at: &Url| url.is_some_and(|url| url.path() == at.path());
    match (at, url) {
        (Some(at), Some(url)) if same_path(&at) => {
            let mut address = url.clone();
            address.set_query(None);
            address.to_string()
        }
        (Some(at), _) => at.to_string(),
        (None, _) => String::new(),
    }
}
