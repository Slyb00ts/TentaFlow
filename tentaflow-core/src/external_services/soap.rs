// ===== File: external_services/soap.rs - SOAP services: the description they are called by, the question and the answer =====
//
// What SOAP is lives in the crate `tentaflow-soap`, which opens no connection.
// Here are the rules of this installation around it: the files of a description
// are kept with the service, a question goes to the address in the settings
// whatever the WSDL says, and a password never leaves by any other way.
//
// A description is named by the hash of its files. "Load" reads the files and
// keeps them in memory under that name; a save writes them down with the
// service. Read once, a description stays in memory under the same name.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use parking_lot::Mutex;
use reqwest::header::{HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tentaflow_protocol::{
    ExternalServiceField, ExternalServiceLogin, ExternalServiceOperation, ExternalServiceSoap,
};
use tentaflow_soap::addressing;
use tentaflow_soap::files::{File, Files, MAX_TOTAL_BYTES};
use tentaflow_soap::message::{self, Check, Options, Reply, ReplyError, Request, RequestError};
use tentaflow_soap::security::{Credentials, PasswordForm, SecurityError};
use tentaflow_soap::value::Field;
use tentaflow_soap::wsdl::{Description, Endpoint, Message, Operation};
use url::Url;

use super::client::{Answer, Call, Fault};
use super::model::{FormError, Secret};
use super::waits::{answer_value, fault_outcome, status_outcome, Outcome};
use super::{ExternalServices, SaveError, Service};
use crate::bus::schema_registry::{SchemaError, SchemaType};
use crate::code_studio::redact::{self, REDACTED};
use crate::db::repository::external_services as repo;

/// Largest packed description. The row travels between nodes in one message.
const MAX_PACKED: usize = 4 << 20;
/// The same before it is packed. JSON may write a file longer than it is, so a
/// description within the limits of the crate can still be too large to keep;
/// it is refused when it is loaded and not when it is needed.
const MAX_UNPACKED: usize = 2 * MAX_TOTAL_BYTES;
/// Bytes of field names, texts and choices in one list of operations.
const MAX_LISTED: usize = 16 << 20;
/// How long a loaded description waits for the form to be saved.
const WAITS_FOR_SAVE: Duration = Duration::from_secs(60 * 60);
const MAX_WAITING: usize = 8;
const MAX_READ: usize = 16;
const NO_DESCRIPTION: &str =
    "the description of the service is missing; load it again in the service settings";

/// The files of a description as one text, and the name of the description.
pub(super) struct Packed {
    pub name: String,
    pub text: String,
}

pub(super) fn pack(files: &[File]) -> Result<Packed, FormError> {
    let list: Vec<(&str, &str)> = files
        .iter()
        .map(|file| (file.location.as_str(), file.text.as_str()))
        .collect();
    let too_large = |_| FormError("soap_too_large");
    let plain = serde_json::to_vec(&list).map_err(|_| FormError("soap_description"))?;
    if plain.len() > MAX_UNPACKED {
        return Err(FormError("soap_too_large"));
    }
    let mut deflate =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    deflate.write_all(&plain).map_err(too_large)?;
    let text = BASE64.encode(deflate.finish().map_err(too_large)?);
    if text.len() > MAX_PACKED {
        return Err(FormError("soap_too_large"));
    }
    Ok(Packed {
        name: hex::encode(Sha256::digest(&plain)),
        text,
    })
}

/// The name and the files of a packed description, or `None` when the text is
/// none.
fn unpack(text: &str) -> Option<(String, Vec<File>)> {
    let packed = BASE64.decode(text).ok()?;
    let mut plain = Vec::new();
    flate2::read::DeflateDecoder::new(packed.as_slice())
        .take(MAX_UNPACKED as u64 + 1)
        .read_to_end(&mut plain)
        .ok()?;
    if plain.len() > MAX_UNPACKED {
        return None;
    }
    let list: Vec<(String, String)> = serde_json::from_slice(&plain).ok()?;
    let files = list
        .into_iter()
        .map(|(location, text)| {
            Some(File {
                location: Url::parse(&location).ok()?,
                text,
            })
        })
        .collect::<Option<_>>()?;
    Some((hex::encode(Sha256::digest(&plain)), files))
}

/// The packed text, if it is the description called `name` and one that can be
/// used.
pub(super) fn checked(name: &str, port: &str, text: &str) -> Option<Arc<Description>> {
    let (found, files) = unpack(text)?;
    if found != name {
        return None;
    }
    let description = read(&files)?;
    description.endpoint(port)?;
    Some(description)
}

/// The settings and the packed files of a description as they may leave this
/// server: an access key pasted with an address is taken out. The files name
/// each other by such addresses, so it goes from their text too, and in the same
/// way, or they would not find each other any more. `None` when the files cannot
/// be packed again.
pub(crate) fn without_keys(soap: &mut ExternalServiceSoap, files: String) -> Option<String> {
    let mut list = unpack(&files).map_or(Vec::new(), |(_, list)| list);
    let mut keys: Vec<(String, String)> = Vec::new();
    let addresses = list.iter().map(|file| file.location.as_str());
    for address in std::iter::once(soap.wsdl_url.as_str()).chain(addresses) {
        for parameter in secret_parameters(address) {
            if keys.iter().any(|(key, _)| key == parameter) {
                continue;
            }
            // Two files may differ by nothing but this value.
            let name = &parameter[..=parameter.find('=').unwrap_or_default()];
            let same = keys.iter().filter(|(key, _)| key.starts_with(name)).count();
            let number = if same == 0 {
                String::new()
            } else {
                (same + 1).to_string()
            };
            keys.push((parameter.to_string(), format!("{name}{REDACTED}{number}")));
        }
    }
    if keys.is_empty() {
        return Some(files);
    }
    for (key, bare) in &keys {
        soap.wsdl_url = with_parameter(&soap.wsdl_url, key, bare);
        for file in &mut list {
            file.location = Url::parse(&with_parameter(file.location.as_str(), key, bare)).ok()?;
            file.text = with_parameter(&file.text, key, bare);
        }
    }
    let packed = pack(&list).ok()?;
    soap.description = packed.name;
    Some(packed.text)
}

/// The packed files of a description without the access keys in their addresses.
pub(crate) fn files_without_keys(files: &str) -> Option<String> {
    // The description starts with the file its own address names.
    without_keys(&mut ExternalServiceSoap::default(), files.to_string())
}

/// The parameters of an address that carry an access key, as `name=value`.
fn secret_parameters(address: &str) -> impl Iterator<Item = &str> {
    let query = address.split_once('?').map_or("", |(_, query)| query);
    query.split('&').filter(|parameter| {
        let alone = format!("https://a/?{parameter}");
        let is_taken_out = parameter.contains(&format!("={REDACTED}"));
        !is_taken_out && redact::redact_url(&alone) != alone
    })
}

/// `text`, an address or a file with addresses, with the parameter `old` of
/// every address written as `new`.
fn with_parameter(text: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    for (at, _) in text.match_indices(old) {
        let after = text[at + old.len()..].chars().next();
        let is_whole = text[..at].ends_with(['?', '&', ';'])
            && after.is_none_or(|c| "&#\"'<".contains(c) || c.is_whitespace());
        if is_whole {
            out.push_str(&text[rest..at]);
            out.push_str(new);
            rest = at + old.len();
        }
    }
    out.push_str(&text[rest..]);
    out
}

fn read(files: &[File]) -> Option<Arc<Description>> {
    let files = Files::restored(files.to_vec());
    Description::read(files.complete().ok()?).ok().map(Arc::new)
}

struct Loaded {
    packed: Packed,
    at: Instant,
}

/// Descriptions in memory, by their name.
#[derive(Default)]
pub(super) struct Descriptions {
    /// Loaded in a form that is not saved yet.
    waiting: Mutex<VecDeque<Loaded>>,
    /// Read before; reading a large one takes a noticeable while.
    read: Mutex<VecDeque<(String, Arc<Description>)>>,
}

impl Descriptions {
    pub fn keep(&self, packed: Packed, description: Arc<Description>) {
        self.remember(&packed.name, description);
        let mut waiting = self.waiting.lock();
        waiting.retain(|other| {
            other.packed.name != packed.name && other.at.elapsed() < WAITS_FOR_SAVE
        });
        if waiting.len() == MAX_WAITING {
            waiting.pop_front();
        }
        waiting.push_back(Loaded {
            packed,
            at: Instant::now(),
        });
    }

    /// The packed files of a description loaded a while ago.
    pub fn loaded(&self, name: &str) -> Option<String> {
        let waiting = self.waiting.lock();
        let found = waiting
            .iter()
            .find(|loaded| loaded.packed.name == name && loaded.at.elapsed() < WAITS_FOR_SAVE)?;
        Some(found.packed.text.clone())
    }

    fn remember(&self, name: &str, description: Arc<Description>) {
        let mut read = self.read.lock();
        read.retain(|(other, _)| other != name);
        if read.len() == MAX_READ {
            read.pop_front();
        }
        read.push_back((name.to_string(), description));
    }

    fn known(&self, name: &str) -> Option<Arc<Description>> {
        let read = self.read.lock();
        let found = read.iter().find(|(other, _)| other == name)?;
        Some(found.1.clone())
    }
}

impl ExternalServices {
    /// The description of a SOAP service. `None` when its files are missing or
    /// broken, which a new load puts right.
    fn description(
        &self,
        service_id: &str,
        soap: &ExternalServiceSoap,
    ) -> anyhow::Result<Option<Arc<Description>>> {
        let known = self.descriptions.known(&soap.description);
        let description = match known {
            Some(description) => description,
            None => {
                let files = repo::files(&self.db, service_id)?;
                let read = files.and_then(|text| checked(&soap.description, &soap.port, &text));
                let Some(description) = read else {
                    return Ok(None);
                };
                self.descriptions
                    .remember(&soap.description, description.clone());
                description
            }
        };
        let has_port = description.endpoint(&soap.port).is_some();
        Ok(has_port.then_some(description))
    }

    /// The packed files a form is saved with: those just loaded or the ones the
    /// service already has.
    pub(super) fn files_to_save(
        &self,
        service_id: &str,
        soap: &ExternalServiceSoap,
    ) -> Result<String, SaveError> {
        let files = match self.descriptions.loaded(&soap.description) {
            Some(files) => Some(files),
            None => repo::files(&self.db, service_id)?,
        };
        files
            .filter(|text| checked(&soap.description, &soap.port, text).is_some())
            // The form stood open too long, or was filled in on another server.
            .ok_or(FormError("soap_description").into())
    }

    /// The operations a SOAP service offers, ready to fill a block in.
    pub(super) fn soap_operations(
        &self,
        service: &Service,
    ) -> Option<Vec<ExternalServiceOperation>> {
        let soap = service.form.soap.as_ref()?;
        let description = self.description(&service.id, soap).ok()??;
        let endpoint = description.endpoint(&soap.port)?;
        let types = &description.types;
        let mut left = MAX_LISTED;
        let mut fields = |message: &Message| fields(message.fields(types), &mut left);
        let wire = |operation: &Operation| ExternalServiceOperation {
            method: "POST".into(),
            path: String::new(),
            summary: operation.doc.clone(),
            path_params: Vec::new(),
            query: Vec::new(),
            headers: Vec::new(),
            body: "soap".into(),
            body_fields: fields(&operation.input),
            answer: operation.output.as_ref().map_or(Vec::new(), &mut fields),
            operation: operation.name.clone(),
        };
        Some(endpoint.operations.iter().map(wire).collect())
    }

    /// Whether the service has the operation, for the check of a flow. `None`
    /// when its description is missing here, which an administrator puts right
    /// without touching the flow.
    pub fn has_operation(&self, service: &Service, operation: &str) -> Option<bool> {
        let soap = service.form.soap.as_ref()?;
        let description = self.description(&service.id, soap).ok()??;
        let endpoint = description.endpoint(&soap.port)?;
        Some(endpoint.operation(operation).is_some())
    }

    /// An answer a process step got at its one-time address, read as what the
    /// service was asked for. Anything else stays as it is.
    pub fn read_late(
        &self,
        org_id: &str,
        service_id: &str,
        operation: &str,
        message_id: &str,
        outcome: Outcome,
    ) -> anyhow::Result<Outcome> {
        // The answer is here, so a service switched off since changes nothing.
        let row = repo::get(&self.db, org_id, service_id)?;
        let soap = row
            .as_ref()
            .and_then(super::form_of)
            .and_then(|form| form.soap);
        let topic = match soap {
            Some(soap) => self
                .description(service_id, &soap)?
                .and_then(|description| Topic::new(description, &soap.port, operation)),
            None => None,
        };
        Ok(match topic {
            Some(topic) => topic.late(message_id, outcome),
            None => refused("soap_description", NO_DESCRIPTION.into()),
        })
    }
}

/// Many operations may share one enormous message. Once `left` is used up, the
/// rest are offered without their fields.
fn fields(fields: Vec<Field>, left: &mut usize) -> Vec<ExternalServiceField> {
    let texts = |field: &Field| {
        let choices: usize = field.choices.iter().map(String::len).sum();
        64 + field.name.len() + field.doc.len() + choices
    };
    let size: usize = fields.iter().map(texts).sum();
    if size > *left {
        *left = 0;
        return Vec::new();
    }
    *left -= size;
    fields
        .into_iter()
        .map(|field| ExternalServiceField {
            name: field.name,
            kind: field.kind.into(),
            required: field.required,
            description: field.doc,
            choices: field.choices,
        })
        .collect()
}

/// One operation of a service.
struct Topic {
    description: Arc<Description>,
    port: String,
    operation: String,
}

impl Topic {
    fn new(description: Arc<Description>, port: &str, operation: &str) -> Option<Self> {
        description.endpoint(port)?.operation(operation)?;
        Some(Topic {
            description,
            port: port.to_string(),
            operation: operation.to_string(),
        })
    }

    fn of(
        services: &ExternalServices,
        service: &Service,
        operation: &str,
    ) -> Result<Self, Outcome> {
        let failed = |code: &str, message: &str| refused(code, message.to_string());
        let soap = service.form.soap.as_ref().ok_or_else(|| {
            failed(
                "operation",
                "the block calls an operation, but the service is no SOAP service any more",
            )
        })?;
        let description = services
            .description(&service.id, soap)
            .map_err(|error| {
                tracing::warn!(service = %service.id, "the files of a service could not be read: {error:#}");
                failed("soap_description", NO_DESCRIPTION)
            })?
            .ok_or_else(|| failed("soap_description", NO_DESCRIPTION))?;
        Topic::new(description, &soap.port, operation).ok_or_else(|| {
            failed(
                "operation",
                "the service has no such operation any more; choose another one in the block",
            )
        })
    }

    fn parts(&self) -> (&Endpoint, &Operation) {
        let endpoint = self.description.endpoint(&self.port);
        endpoint
            .and_then(|endpoint| Some((endpoint, endpoint.operation(&self.operation)?)))
            .expect("checked in `new`")
    }

    fn read(
        &self,
        content_type: &str,
        body: &[u8],
        question: message::Question<'_>,
    ) -> Result<Reply, ReplyError> {
        let (_, operation) = self.parts();
        let types = &self.description.types;
        let now = chrono::Utc::now();
        message::reply(types, operation, content_type, body, question, now)
    }

    /// An envelope that came to a one-time address, kept there as a text.
    fn late(&self, message_id: &str, outcome: Outcome) -> Outcome {
        let Outcome::Done { body } = outcome else {
            return outcome;
        };
        let text = body.get("text").and_then(Value::as_str).unwrap_or_default();
        let kind = "text/xml; charset=utf-8";
        match self.read(kind, text.as_bytes(), message::Question::Named(message_id)) {
            Ok(Reply::Answer(body)) => Outcome::Done { body },
            Ok(Reply::Fault(fault)) => fault_of(fault, None),
            Err(error) => unreadable(&error, None),
        }
    }
}

/// A question to one operation, which can be put into any number of messages:
/// each gets a time and a one-time number of its own, but they all are the same
/// question.
pub struct Question {
    topic: Topic,
    value: Value,
    to: Url,
    credentials: Option<(String, Secret, PasswordForm)>,
    timestamp: bool,
    message_id: Option<String>,
    reply_to: Option<String>,
}

/// What came back on the connection of the question.
pub struct Received {
    pub outcome: Outcome,
    /// The service said what became of the question. Otherwise it only took it,
    /// and a result may still come to the address in the question.
    pub settled: bool,
}

/// The number of the question a process step asks. It is the same however often
/// the call is tried, and known again when the answer arrives.
pub fn step_message_id(invocation_id: &str, attempt: u32) -> String {
    let digest = Sha256::digest(format!("soap-message|{invocation_id}|{attempt}"));
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    let id = uuid::Builder::from_custom_bytes(bytes).into_uuid();
    format!("urn:uuid:{id}")
}

/// What a block asks a service for.
pub struct Asked {
    pub operation: String,
    /// The fields of the message; nothing for one without any.
    pub value: Value,
    pub to: Url,
    /// The number the question has already, if it has one.
    pub message_id: Option<String>,
    /// The one-time address of an answer that comes later.
    pub reply_to: Option<String>,
}

impl Question {
    /// Checks what is asked against the description of the service.
    pub fn ask(
        services: &ExternalServices,
        service: &Service,
        asked: Asked,
    ) -> Result<Self, Outcome> {
        let Asked {
            operation,
            value,
            to,
            message_id,
            reply_to,
        } = asked;
        let topic = Topic::of(services, service, &operation)?;
        let soap = service.form.soap.clone().unwrap_or_default();
        let credentials = match (&service.form.login, &service.secret) {
            (ExternalServiceLogin::MessagePassword { username, digest }, Some(secret)) => {
                let form = match digest {
                    true => PasswordForm::Digest,
                    false => PasswordForm::Text,
                };
                Some((username.clone(), secret.clone(), form))
            }
            _ => None,
        };
        let numbered = soap.addressing || reply_to.is_some();
        let question = Question {
            topic,
            value,
            to,
            credentials,
            timestamp: soap.timestamp,
            message_id: numbered.then(|| message_id.unwrap_or_else(addressing::message_id)),
            reply_to,
        };
        let request = question.request()?;
        for part in &request.checks {
            follows(part)?;
        }
        Ok(question)
    }

    fn request(&self) -> Result<Request, Outcome> {
        let (endpoint, operation) = self.topic.parts();
        let credentials = self.credentials.as_ref();
        let options = Options {
            to: &self.to,
            credentials: credentials.map(|(username, secret, form)| Credentials {
                username,
                password: secret.expose(),
                form: *form,
            }),
            timestamp: self.timestamp,
            message_id: self.message_id.as_deref(),
            reply_to: self.reply_to.as_deref(),
            now: chrono::Utc::now(),
        };
        let types = &self.topic.description.types;
        message::request(types, endpoint, operation, &self.value, &options).map_err(|error| {
            match error {
                RequestError::Value(error) => refused(
                    "soap_value",
                    format!("the message for the service: {error}"),
                ),
                RequestError::Security(error) => refused(
                    "soap_security",
                    format!("the message for the service: {error}"),
                ),
            }
        })
    }

    /// Makes `call` carry the question, in a message of its own.
    pub fn put_into(&self, call: &mut Call) -> Result<(), Outcome> {
        let request = self.request()?;
        let header = |text: &str| {
            HeaderValue::from_str(text).map_err(|_| {
                refused(
                    "soap_description",
                    "the description of the service names an action that cannot be sent".into(),
                )
            })
        };
        let accept = HeaderValue::from_static("text/xml, application/soap+xml");
        call.headers.insert(ACCEPT, accept);
        call.headers
            .insert(CONTENT_TYPE, header(&request.content_type)?);
        call.headers.remove("soapaction");
        if let Some(action) = &request.soap_action {
            call.headers.insert("soapaction", header(action)?);
        }
        call.body = Some(request.body.into_bytes());
        Ok(())
    }

    /// Reads what came back on the same connection. A fault is a fault whatever
    /// the HTTP status says.
    pub fn read(&self, answer: &Answer) -> Received {
        let status = answer.status.as_u16();
        let success = answer.status.is_success();
        let known = message::Question::Known(self.message_id.as_deref());
        let promised = self.topic.parts().1.output.is_some();
        let settled = |outcome| Received {
            outcome,
            settled: true,
        };
        match self.topic.read(&answer.content_type, &answer.body, known) {
            Ok(Reply::Fault(fault)) => settled(fault_of(fault, Some(status))),
            _ if !success => settled(status_outcome(status, answer_value(answer))),
            Ok(Reply::Answer(body)) => Received {
                outcome: Outcome::Done { body },
                settled: promised,
            },
            // Whatever a service says to a message it does not answer, it took it.
            Err(_) if !promised => Received {
                outcome: Outcome::Done { body: json!({}) },
                settled: false,
            },
            // How a service says that it answers elsewhere.
            Err(error @ ReplyError::Empty) => Received {
                outcome: unreadable(&error, Some(status)),
                settled: false,
            },
            Err(error) => settled(unreadable(&error, Some(status))),
        }
    }

    /// Reads what came to the one-time address.
    pub fn late(&self, outcome: Outcome) -> Outcome {
        let id = self.message_id.as_deref().unwrap_or_default();
        self.topic.late(id, outcome)
    }
}

/// Whether a part of the message is what the schema of the service asks for.
/// The text names the field, never its value.
fn follows(part: &Check) -> Result<(), Outcome> {
    let xsd = SchemaType::Xsd.ops();
    let checked = xsd
        .compile(&part.schema)
        .and_then(|schema| xsd.validate(&schema, part.document.as_bytes()));
    match checked {
        Ok(()) => Ok(()),
        Err(SchemaError::Violation(reason)) => Err(refused(
            "soap_value",
            format!("the message does not fit the description of the service: {reason}"),
        )),
        // The service checks its messages itself; a schema too large or too
        // unusual for the check here must not stop the call.
        Err(error) => {
            let error = redact::redact_text(&error.to_string());
            tracing::debug!("external service: a SOAP message goes out unchecked: {error}");
            Ok(())
        }
    }
}

fn refused(code: &str, message: String) -> Outcome {
    Outcome::Failed {
        code: code.into(),
        message,
        status: None,
        body: Value::Null,
    }
}

/// The words of the service go to the next step only; the message, which also
/// goes to a log, has the code of the fault.
fn fault_of(fault: message::Fault, status: Option<u16>) -> Outcome {
    let code: String = fault
        .code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(80)
        .collect();
    let body = json!({ "code": code, "reason": fault.reason, "detail": fault.detail });
    let login = [
        "FailedAuthentication",
        "InvalidSecurityToken",
        "Client.Authentication",
    ];
    if login.contains(&code.as_str()) {
        let Outcome::Failed { code, message, .. } = fault_outcome(Fault::Login) else {
            unreachable!("a fault is a failure")
        };
        return Outcome::Failed {
            code,
            message,
            status,
            body,
        };
    }
    let named = match code.is_empty() {
        true => String::new(),
        false => format!(" ({code})"),
    };
    Outcome::Failed {
        code: "soap_fault".into(),
        message: match fault.about_request {
            true => format!("the service refused the message{named}; the answer says why"),
            false => format!("the service could not do what it was asked for{named}"),
        },
        status,
        body,
    }
}

fn unreadable(error: &ReplyError, status: Option<u16>) -> Outcome {
    let code = match error {
        ReplyError::Security(SecurityError::Expired) => "soap_expired",
        _ => "soap_answer",
    };
    Outcome::Failed {
        code: code.into(),
        message: format!("the answer of the service cannot be used: {error}"),
        status,
        body: Value::Null,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A description of the crate, read from its files.
    pub fn files(start: &str) -> Vec<File> {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../tentaflow-soap/tests/data");
        let bytes = |url: &Url| std::fs::read(format!("{root}{}", url.path())).unwrap();
        let url = Url::parse("https://opis.example/").unwrap();
        let url = url.join(start).unwrap();
        let mut files = Files::at(url.clone(), &bytes(&url), None).unwrap();
        while let Some(url) = files.wanted() {
            files.add(url.clone(), &bytes(&url), None).unwrap();
        }
        files.complete().unwrap().to_vec()
    }

    /// Keeps the description for a save and gives the settings that use it.
    pub fn loaded(services: &ExternalServices, start: &str) -> ExternalServiceSoap {
        let files = files(start);
        let description = read(&files).unwrap();
        let packed = pack(&files).unwrap();
        let endpoint = description.endpoint("").unwrap();
        let soap = ExternalServiceSoap {
            wsdl_url: String::new(),
            description: packed.name.clone(),
            port: endpoint.port.clone(),
            addressing: endpoint.needs.addressing,
            timestamp: endpoint.needs.timestamp,
        };
        services.descriptions.keep(packed, description);
        soap
    }

    #[test]
    fn a_packed_description_is_the_same_one_or_none() {
        let packed = pack(&files("wcf/service.wsdl")).unwrap();
        let port = {
            let description = checked(&packed.name, "", &packed.text).expect("usable");
            description.endpoints[0].port.clone()
        };
        assert!(checked(&packed.name, &port, &packed.text).is_some());
        assert!(checked(&packed.name, "inny", &packed.text).is_none());
        assert!(checked("inna", &port, &packed.text).is_none());
        assert!(checked(&packed.name, &port, "to nie to").is_none());
        // A text that grows without an end is cut off.
        let mut bomb =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        bomb.write_all(&vec![b'['; 3 * MAX_TOTAL_BYTES]).unwrap();
        assert!(unpack(&BASE64.encode(bomb.finish().unwrap())).is_none());
    }

    /// What was kept can be read again, up to the last byte that is kept.
    #[test]
    fn a_description_is_refused_when_it_is_packed_and_never_later() {
        let file = |length: usize| File {
            location: Url::parse("https://a.example/a.wsdl").unwrap(),
            text: "a".repeat(length),
        };
        let around = serde_json::to_vec(&[(file(0).location.as_str(), "")]).unwrap();
        let largest = MAX_UNPACKED - around.len();
        let packed = pack(&[file(largest)]).unwrap();
        let (name, files) = unpack(&packed.text).expect("what was packed");
        assert_eq!((name, files[0].text.len()), (packed.name, largest));
        assert!(pack(&[file(largest + 1)]).is_err());
    }

    /// A server that asks for a key in the address puts it into every address
    /// of its files.
    #[test]
    fn a_description_leaves_the_server_without_the_key_in_its_addresses() {
        let mut list = files("wcf/service.wsdl");
        let names: Vec<_> = list
            .iter()
            .map(|file| file.location.path().rsplit('/').next().unwrap().to_string())
            .collect();
        // Told apart by a value that looks like a key itself.
        let query =
            |number: usize| format!("part={number}f3b9c27d41e86a05b7c9d2&token=tajny-klucz");
        for (number, file) in list.iter_mut().enumerate() {
            for (other, name) in names.iter().enumerate() {
                let written = format!("\"?{}\"", query(other).replace('&', "&amp;"));
                file.text = file.text.replace(&format!("\"{name}\""), &written);
            }
            let address = format!("https://a.example/u.svc?{}", query(number));
            file.location = Url::parse(&address).unwrap();
        }
        let address = "https://a.example/u.svc?wsdl&token=tajny-klucz";
        list[0].location = Url::parse(address).unwrap();
        let packed = pack(&list).unwrap();
        let mut soap = ExternalServiceSoap {
            wsdl_url: address.into(),
            description: packed.name.clone(),
            ..Default::default()
        };
        assert!(checked(&packed.name, "", &packed.text).is_some());

        let bare = without_keys(&mut soap, packed.text).unwrap();
        assert_eq!(
            soap.wsdl_url,
            "https://a.example/u.svc?wsdl&token=[redacted]"
        );
        assert_eq!(soap.wsdl_url, redact::redact_url(address));
        let (_, files) = unpack(&bare).unwrap();
        for file in &files {
            let whole = format!("{} {}", file.location, file.text);
            assert!(!whole.contains("tajny-klucz") && !whole.contains("f3b9c27d"));
        }
        assert!(
            checked(&soap.description, "", &bare).is_some(),
            "still whole"
        );

        // The same again on the server it came to, and nothing to take out.
        let mut again = soap.clone();
        assert_eq!(without_keys(&mut again, bare.clone()), Some(bare));
        assert_eq!(again, soap);
    }

    #[test]
    fn a_loaded_description_waits_for_the_save_and_makes_room_for_others() {
        let descriptions = Descriptions::default();
        let description = read(&files("pacjenci.wsdl")).unwrap();
        for number in 0..=MAX_WAITING {
            let packed = Packed {
                name: number.to_string(),
                text: format!("t{number}"),
            };
            descriptions.keep(packed, description.clone());
        }
        assert_eq!(descriptions.loaded("0"), None);
        assert_eq!(descriptions.loaded("1").as_deref(), Some("t1"));
        assert_eq!(descriptions.loaded("8").as_deref(), Some("t8"));
        assert!(descriptions.known("0").is_some(), "read once is known");
    }

    /// The schema check here and the crate that writes for it have to agree.
    #[test]
    fn every_message_of_every_description_can_be_checked() {
        let xsd = SchemaType::Xsd.ops();
        let mut seen = 0;
        for start in ["pacjenci.wsdl", "wcf/service.wsdl", "cxf/recepty.wsdl"] {
            let description = read(&files(start)).unwrap();
            for operation in description
                .endpoints
                .iter()
                .flat_map(|endpoint| &endpoint.operations)
            {
                let input = &operation.input;
                for element in input.body.iter().chain(&input.headers) {
                    let schema = description.types.outline(element).expect("a schema");
                    if let Err(error) = xsd.compile(&schema) {
                        panic!("{start} {}: {error}\n{schema}", operation.name);
                    }
                    seen += 1;
                }
            }
        }
        assert!(seen >= 8, "{seen}");
    }

    #[test]
    fn a_step_asks_under_one_number_until_it_is_tried_again() {
        let id = step_message_id("krok", 1);
        assert_eq!(id, step_message_id("krok", 1));
        assert_ne!(id, step_message_id("krok", 2));
        assert!(id.starts_with("urn:uuid:") && !id.contains("krok"));
    }
}
