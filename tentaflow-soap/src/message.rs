//! The envelope: a request for one operation and what came back.

use chrono::{DateTime, Utc};
use roxmltree::Node;
use serde_json::{Map, Value};
use url::Url;

use crate::addressing;
use crate::read::{self, ReadError, MESSAGE};
use crate::schema::{Element as Declared, Types};
use crate::security::{self, Credentials, SecurityError, WSSE};
use crate::value::{self, text, Field, Reading, ValueError};
use crate::wsdl::{Endpoint, Message, Operation};
use crate::xml::Element;

pub const SOAP_11: &str = "http://schemas.xmlsoap.org/soap/envelope/";
pub const SOAP_12: &str = "http://www.w3.org/2003/05/soap-envelope";
/// Key of the header parts of a message next to the fields of its body.
pub const HEADERS: &str = "_headers";
/// Parts in the header of an answer.
const MAX_HEADERS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Soap11,
    Soap12,
}

impl Version {
    pub fn ns(self) -> &'static str {
        match self {
            Version::Soap11 => SOAP_11,
            Version::Soap12 => SOAP_12,
        }
    }

    pub fn number(self) -> &'static str {
        match self {
            Version::Soap11 => "1.1",
            Version::Soap12 => "1.2",
        }
    }
}

impl Message {
    /// The fields of the message for a person who fills it in.
    pub fn fields(&self, types: &Types) -> Vec<Field> {
        let mut fields = self
            .body
            .as_ref()
            .map_or(Vec::new(), |body| types.fields(body));
        for header in &self.headers {
            let name = format!("{HEADERS}.{}", header.name.local);
            let whole = value::named_field(types, header, &name);
            let inside = types
                .fields(header)
                .into_iter()
                .filter(|_| whole.kind == "object");
            let inside = inside.map(|field| Field {
                name: format!("{name}.{}", field.name),
                // A header nobody fills in is not sent.
                required: false,
                ..field
            });
            fields.extend(std::iter::once(whole.clone()).chain(inside));
        }
        fields
    }

    fn write(
        &self,
        types: &Types,
        value: &Value,
    ) -> Result<(Option<Element>, Vec<Element>), ValueError> {
        let mut fields = match value {
            Value::Object(fields) => fields.clone(),
            _ => Map::new(),
        };
        let given = fields.remove(HEADERS).unwrap_or_default();
        let headers = value::write_each(types, &self.headers, &given, HEADERS)?;
        let rest = match value {
            Value::Object(_) => &Value::Object(fields),
            other => other,
        };
        let body = match &self.body {
            Some(body) => Some(value::write(types, body, rest)?),
            None => {
                value::nothing(rest)?;
                None
            }
        };
        Ok((body, headers))
    }
}

/// How a request goes out, apart from what it says.
pub struct Options<'o> {
    /// Where it goes: the address in the settings, not the one in the WSDL.
    pub to: &'o Url,
    pub credentials: Option<Credentials<'o>>,
    pub timestamp: bool,
    /// Number of the question ([`addressing::message_id`]); puts the headers of
    /// WS-Addressing into the message. A repeated question keeps its number, so
    /// a service can tell that it already knows it.
    pub message_id: Option<&'o str>,
    /// Where the answer goes when it comes later; needs `message_id`.
    pub reply_to: Option<&'o str>,
    pub now: DateTime<Utc>,
}

/// A request ready to be sent. It may hold a password, so it has no `Debug`.
pub struct Request {
    pub content_type: String,
    /// Value of the `SOAPAction` header, which only SOAP 1.1 has.
    pub soap_action: Option<String>,
    pub body: String,
    pub checks: Vec<Check>,
}

/// A part of the message without namespaces and an XSD it has to follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub schema: String,
    pub document: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    #[error(transparent)]
    Value(#[from] ValueError),
    #[error(transparent)]
    Security(#[from] SecurityError),
}

/// Puts `value` into a request for `operation`.
pub fn request(
    types: &Types,
    endpoint: &Endpoint,
    operation: &Operation,
    value: &Value,
    options: &Options<'_>,
) -> Result<Request, RequestError> {
    let (body, own_headers) = operation.input.write(types, value)?;
    let declared = operation.input.body.iter().chain(&operation.input.headers);
    let written = body.iter().chain(&own_headers);
    let checks = written
        .filter_map(|element| {
            let declared = declared
                .clone()
                .find(|declared| declared.name == element.name)?;
            Some(Check {
                schema: types.outline(declared)?,
                document: element.plain(),
            })
        })
        .collect();
    let version = endpoint.version;
    let mut headers = Vec::new();
    if let Some(id) = options.message_id {
        let to = options.to.as_str();
        headers.extend(addressing::headers(
            to,
            &operation.action,
            id,
            options.reply_to,
        ));
    }
    headers.extend(security::header(
        options.to,
        version,
        options.credentials.as_ref(),
        options.timestamp,
        options.now,
    )?);
    headers.extend(own_headers);
    let mut envelope = Element::of(version.ns(), "Envelope");
    if !headers.is_empty() {
        let header = headers
            .into_iter()
            .fold(Element::of(version.ns(), "Header"), Element::with);
        envelope = envelope.with(header);
    }
    let content = body
        .into_iter()
        .fold(Element::of(version.ns(), "Body"), Element::with);
    let action = &operation.soap_action;
    Ok(Request {
        content_type: match version {
            Version::Soap11 => "text/xml; charset=utf-8".to_string(),
            Version::Soap12 if action.is_empty() => {
                "application/soap+xml; charset=utf-8".to_string()
            }
            Version::Soap12 => {
                format!(
                    "application/soap+xml; charset=utf-8; action={}",
                    quoted(action)
                )
            }
        },
        soap_action: (version == Version::Soap11).then(|| quoted(action)),
        body: envelope.with(content).document(),
        checks,
    })
}

/// A quoted value of an HTTP header.
fn quoted(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// What the service said.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Answer(Value),
    Fault(Fault),
}

/// The service answered that it did not do what it was asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    /// The most precise code there is, without its prefix.
    pub code: String,
    /// The service blames the request, so sending it again changes nothing.
    pub about_request: bool,
    pub reason: String,
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("the answer is empty")]
    Empty,
    #[error("the answer is not a SOAP message")]
    NotSoap,
    #[error("the answer cannot be read: {0}")]
    Read(#[from] ReadError),
    #[error("the answer has attachments, which are not read")]
    Attachments,
    #[error("the answer holds `{found}` instead of `{expected}`")]
    Other { expected: String, found: String },
    #[error("the answer requires its `{0}` header to be understood")]
    MustUnderstand(String),
    #[error("the answer belongs to another question")]
    NotOurs,
    #[error(transparent)]
    Security(#[from] SecurityError),
}

/// Which message an answer must name as its question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question<'q> {
    /// The answer came on the connection of the request, so it need not say.
    Known(Option<&'q str>),
    /// The answer came on its own.
    Named(&'q str),
}

/// Reads what came back for a request of `operation`.
pub fn reply(
    types: &Types,
    operation: &Operation,
    content_type: &str,
    bytes: &[u8],
    question: Question<'_>,
    now: DateTime<Utc>,
) -> Result<Reply, ReplyError> {
    let kind = content_type.trim_start().to_ascii_lowercase();
    if kind.starts_with("multipart/") {
        return Err(ReplyError::Attachments);
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(ReplyError::Empty);
    }
    let source = read::decode(bytes, charset(content_type), &MESSAGE)?;
    let document = match read::parse(&source, &MESSAGE) {
        Ok(document) => document,
        // An error page of a server in front of the service.
        Err(ReadError::Malformed | ReadError::Dtd) if !kind.contains("xml") => {
            return Err(ReplyError::NotSoap);
        }
        Err(error) => return Err(error.into()),
    };
    let envelope = document.root_element();
    let ns = envelope.tag_name().namespace().unwrap_or_default();
    if envelope.tag_name().name() != "Envelope" || !matches!(ns, SOAP_11 | SOAP_12) {
        return Err(ReplyError::NotSoap);
    }
    let mut bodies = envelope
        .children()
        .filter(|node| node.has_tag_name((ns, "Body")));
    let (Some(body), None) = (bodies.next(), bodies.next()) else {
        return Err(ReplyError::NotSoap);
    };
    let header = envelope
        .children()
        .find(|node| node.has_tag_name((ns, "Header")));
    let output = operation.output.as_ref();
    let declared = output.map_or(&[][..], |output| output.headers.as_slice());
    if let Some(header) = header {
        check_headers(header, ns, declared, now)?;
    }
    let related = header.and_then(addressing::relates_to);
    let ours = match question {
        Question::Known(id) => related.is_none() || id.is_none() || related.as_deref() == id,
        Question::Named(id) => related.as_deref() == Some(id),
    };
    if !ours {
        return Err(ReplyError::NotOurs);
    }
    let reading = Reading::new(types);
    let first = body.children().find(Node::is_element);
    if let Some(fault) = first.filter(|node| node.has_tag_name((ns, "Fault"))) {
        let fault = read_fault(&reading, &operation.faults, fault, ns)?;
        return Ok(Reply::Fault(fault));
    }
    let mut answer = match (output.and_then(|output| output.body.as_ref()), first) {
        (Some(expected), Some(found)) if found.tag_name().name() == expected.name.local => {
            reading.message(expected, found)?
        }
        (Some(expected), found) => {
            return Err(ReplyError::Other {
                expected: expected.name.local.clone(),
                found: found.map_or(String::new(), |found| found.tag_name().name().to_string()),
            });
        }
        // A service that promised nothing and answers later all the same.
        (None, Some(found)) => {
            let name = found.tag_name().name().to_string();
            Value::Object(Map::from_iter([(name, reading.unknown(found)?)]))
        }
        (None, None) => Value::Object(Map::new()),
    };
    let headers = header.map_or(Ok(Map::new()), |header| {
        read_headers(&reading, declared, header)
    })?;
    if let (Value::Object(answer), false) = (&mut answer, headers.is_empty()) {
        answer.insert(HEADERS.to_string(), Value::Object(headers));
    }
    Ok(Reply::Answer(answer))
}

pub(crate) fn charset(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|part| {
        let (name, value) = part.split_once('=')?;
        let named = name.trim().eq_ignore_ascii_case("charset");
        named.then(|| value.trim().trim_matches(['"', '\'']))
    })
}

/// Refuses a header the service says must be understood and nobody here does.
fn check_headers(
    header: Node<'_, '_>,
    ns: &str,
    declared: &[Declared],
    now: DateTime<Utc>,
) -> Result<(), ReplyError> {
    for (index, part) in header.children().filter(Node::is_element).enumerate() {
        if index == MAX_HEADERS {
            return Err(ReadError::TooLarge.into());
        }
        let must = matches!(
            part.attribute((ns, "mustUnderstand")).map(str::trim),
            Some("1" | "true")
        );
        let name = part.tag_name();
        if name.namespace() == Some(WSSE) && name.name() == "Security" {
            security::check_answer(part, now)?;
        } else if must
            && name.namespace() != Some(addressing::NS)
            && !declared.iter().any(|known| known.name.local == name.name())
        {
            return Err(ReplyError::MustUnderstand(name.name().to_string()));
        }
    }
    Ok(())
}

fn read_headers(
    reading: &Reading<'_>,
    declared: &[Declared],
    header: Node<'_, '_>,
) -> Result<Map<String, Value>, ReadError> {
    let mut out = Map::new();
    for part in header.children().filter(Node::is_element) {
        let name = part.tag_name().name();
        if let Some(known) = declared.iter().find(|known| known.name.local == name) {
            out.insert(name.to_string(), reading.named(known, part)?);
        }
    }
    Ok(out)
}

fn read_fault(
    reading: &Reading<'_>,
    declared: &[Declared],
    fault: Node<'_, '_>,
    ns: &str,
) -> Result<Fault, ReadError> {
    // SOAP 1.1 leaves these names without a namespace.
    let inside = |node: Node<'_, '_>, name: &str| {
        let mut found = node
            .children()
            .filter(|child| child.tag_name().name() == name);
        found.next().map(|child| child.id())
    };
    let document = fault.document();
    let at = |id| document.get_node(id);
    let words = |node: Node<'_, '_>| text(node).split_whitespace().collect::<Vec<_>>().join(" ");
    let local = |code: String| code.rsplit(':').next().unwrap_or_default().to_string();
    let (code, about_request, reason, detail) = if ns == SOAP_11 {
        let code = inside(fault, "faultcode")
            .and_then(at)
            .map_or(String::new(), words);
        let code = local(code);
        // `Client.Authentication` is a more precise `Client`.
        let about_request = code.split('.').next() == Some("Client");
        let reason = inside(fault, "faultstring")
            .and_then(at)
            .map_or(String::new(), words);
        (
            code,
            about_request,
            reason,
            inside(fault, "detail").and_then(at),
        )
    } else {
        let mut codes = Vec::new();
        let mut level = inside(fault, "Code").and_then(at);
        while let Some(node) = level {
            codes.extend(inside(node, "Value").and_then(at).map(words).map(local));
            level = inside(node, "Subcode").and_then(at);
        }
        let reasons = inside(fault, "Reason").and_then(at);
        let reason = reasons
            .and_then(|node| inside(node, "Text"))
            .and_then(at)
            .map_or(String::new(), words);
        let about_request = codes.first().is_some_and(|code| code == "Sender");
        let code = codes.pop().unwrap_or_default();
        (
            code,
            about_request,
            reason,
            inside(fault, "Detail").and_then(at),
        )
    };
    let mut parts = Map::new();
    for part in detail
        .into_iter()
        .flat_map(|node| node.children())
        .filter(Node::is_element)
    {
        let name = part.tag_name().name();
        let value = match declared.iter().find(|known| known.name.local == name) {
            Some(known) => reading.named(known, part)?,
            None => reading.unknown(part)?,
        };
        parts.insert(name.to_string(), value);
    }
    Ok(Fault {
        code,
        about_request,
        reason,
        detail: match (parts.is_empty(), detail) {
            (true, Some(detail)) if !words(detail).is_empty() => Value::String(words(detail)),
            _ => Value::Object(parts),
        },
    })
}
