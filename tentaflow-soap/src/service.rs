//! Our own service for other systems: a flow with a described input and
//! result, offered over SOAP 1.1 and 1.2 at one address.
//!
//! The WSDL is made from the two descriptions (JSON Schema) and read back by
//! [`Description::read`], so what the WSDL promises is exactly what a question
//! is read with and an answer written with. One operation, `Run`, document and
//! literal, wrapped, as WS-I Basic Profile has it.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use roxmltree::Node;
use serde_json::{Map, Value};
use url::Url;

use crate::addressing::{self, ANONYMOUS};
use crate::files::{File, WSDL, XSD};
use crate::message::{charset, Version, SOAP_11, SOAP_12};
use crate::read::{self, ReadError, MESSAGE};
use crate::security::{self, Login, LoginError, WSSE};
use crate::value::{self, text, Reading, ValueError};
use crate::wsdl::{Description, Operation};
use crate::xml::{escape, Element};

/// The one operation of a flow.
pub const OPERATION: &str = "Run";
const SERVICE: &str = "FlowService";
const PORT_11: &str = "FlowSoap11";
const PORT_12: &str = "FlowSoap12";
const BINDING_11: &str = "http://schemas.xmlsoap.org/wsdl/soap/";
const BINDING_12: &str = "http://schemas.xmlsoap.org/wsdl/soap12/";
const WSAM: &str = "http://www.w3.org/2007/05/addressing/metadata";
const HTTP: &str = "http://schemas.xmlsoap.org/soap/http";
/// The answer goes nowhere: allowed, it then comes back on the connection.
const NONE: &str = "http://www.w3.org/2005/08/addressing/none";
/// The action of every fault, by WS-Addressing.
const FAULT_ACTION: &str = "http://www.w3.org/2005/08/addressing/soap/fault";
/// The namespace of a fault written before anybody knows which service is asked.
const NO_SERVICE: &str = "urn:tentaflow:flow";
/// Levels of fields inside fields.
const MAX_DEPTH: usize = 32;
/// Fields of the input and the result together.
const MAX_FIELDS: usize = 400;
/// Names a message may carry beside its fields (see [`crate::message::HEADERS`]
/// and [`crate::value`]); a field of the same name would be read as them.
const TAKEN: &[&str] = &["_headers", "_xml", "_text"];

/// A flow as somebody describes it to the world.
pub struct Offer<'o> {
    /// The name the flow is published under.
    pub name: &'o str,
    /// What people call it.
    pub title: &'o str,
    pub doc: &'o str,
    /// Where it answers: the full address of its SOAP endpoint.
    pub address: &'o str,
    /// JSON Schema of what a question carries: an object with fields.
    pub input: &'o Value,
    /// JSON Schema of the result: an object with fields.
    pub output: &'o Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Input,
    Result,
}

impl std::fmt::Display for Side {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Side::Input => "input",
            Side::Result => "result",
        })
    }
}

/// Why a flow cannot be offered over SOAP as it is described.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OfferError {
    #[error("the {0} of a SOAP service has to be described as an object with fields")]
    NotFields(Side),
    #[error(
        "the field `{0}` cannot be a name in XML: it has to start with a letter or `_` \
         and hold only letters, digits, `_`, `-` and `.`"
    )]
    Name(String),
    #[error("the field `{0}` has no type a SOAP service can describe")]
    Type(String),
    #[error("the field `{0}` is described by other descriptions ($ref, oneOf, anyOf, allOf, not), which a SOAP service cannot describe")]
    Composite(String),
    #[error("the field `{0}` is a list of lists, which a SOAP service cannot describe")]
    ListOfLists(String),
    #[error("the description has fields more than {MAX_DEPTH} levels deep")]
    TooDeep,
    #[error("the description has more than {MAX_FIELDS} fields")]
    TooLarge,
    #[error("the address of the service is not a full address: {0}")]
    Address(String),
    /// A bug: what was written here cannot be read here.
    #[error("the description made for the service cannot be read back: {0}")]
    Unreadable(String),
}

/// A flow ready to be called: its WSDL and what reads and writes its messages.
pub struct Service {
    wsdl: String,
    description: Description,
    target: String,
}

/// A question that was read, before the flow runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub version: Version,
    /// The fields of the question.
    pub input: Value,
    /// `wsa:MessageID`; the answer names it in `wsa:RelatesTo`.
    pub message_id: Option<String>,
}

/// Why a question is not taken. Every one of them is the asker's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the message cannot be read: {0}")]
    Read(ReadError),
    #[error("this is not a SOAP 1.1 or SOAP 1.2 message")]
    NotSoap,
    #[error("the message has attachments, which this service does not read")]
    Attachments,
    #[error("the header `{0}` has to be understood and this service does not know it")]
    MustUnderstand(String),
    #[error("answers go back on the same connection only, not to `{0}`")]
    OnlyAnonymous(String),
    #[error("this service offers the action `{expected}`, the message asks for `{found}`")]
    Action { expected: String, found: String },
    #[error("the body has to hold `{expected}`, it holds `{found}`")]
    Body { expected: String, found: String },
    #[error("{0}")]
    Login(LoginError),
}

/// How the asker was let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// By something outside the message, an API key; a login inside it is refused.
    Outside,
    /// By the login inside the message, checked after [`login`].
    Login,
}

/// The login of a question, read before anybody knows which service it asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub version: Version,
    pub message_id: Option<String>,
    pub login: Login,
}

impl Signed {
    /// The question refused because of its login.
    pub fn refused(&self, error: LoginError) -> Refused {
        Refused {
            version: self.version,
            message_id: self.message_id.clone(),
            refusal: Refusal::Login(error),
        }
    }
}

/// A question refused before the flow runs, with what the fault needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub version: Version,
    pub message_id: Option<String>,
    pub refusal: Refusal,
}

/// What goes back on the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

/// A fault of our own: a sentence for the asker and the number under which the
/// rest is in our records. Nothing from inside the program goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure<'f> {
    /// The question was wrong, so asking again changes nothing.
    pub about_request: bool,
    pub reason: &'f str,
    /// The number of the event in our records.
    pub event: Option<&'f str>,
}

impl Service {
    pub fn new(offer: &Offer<'_>) -> Result<Service, OfferError> {
        let location =
            Url::parse(offer.address).map_err(|_| OfferError::Address(offer.address.into()))?;
        if location.cannot_be_a_base() || location.host_str().is_none() {
            return Err(OfferError::Address(offer.address.into()));
        }
        let target = target(offer.name);
        let wsdl = wsdl(offer, &target)?;
        let file = File {
            location,
            text: wsdl.clone(),
        };
        let description = Description::read(std::slice::from_ref(&file))
            .map_err(|error| OfferError::Unreadable(error.to_string()))?;
        let service = Service {
            wsdl,
            description,
            target,
        };
        for port in [PORT_11, PORT_12] {
            service
                .description
                .endpoint(port)
                .and_then(|endpoint| endpoint.operation(OPERATION))
                .ok_or_else(|| OfferError::Unreadable(format!("{port} has no {OPERATION}")))?;
        }
        Ok(service)
    }

    /// The WSDL, one file with its schema inside.
    pub fn wsdl(&self) -> &str {
        &self.wsdl
    }

    /// The SOAP action of the operation; the same for both versions.
    pub fn action(&self) -> String {
        format!("{}:{OPERATION}", self.target)
    }

    fn operation(&self, version: Version) -> &Operation {
        let port = match version {
            Version::Soap11 => PORT_11,
            Version::Soap12 => PORT_12,
        };
        self.description
            .endpoint(port)
            .and_then(|endpoint| endpoint.operation(OPERATION))
            .expect("checked when the service was made")
    }

    /// Reads a question. `soap_action` is the `SOAPAction` header of SOAP 1.1;
    /// SOAP 1.2 carries the action in the content type.
    pub fn question(
        &self,
        content_type: &str,
        soap_action: Option<&str>,
        bytes: &[u8],
        entry: Entry,
    ) -> Result<Asked, Refused> {
        envelope(content_type, bytes, |opened| {
            let version = opened.version;
            let message_id = opened.message_id;
            let refuse = |refusal| Refused {
                version,
                message_id: message_id.clone(),
                refusal,
            };
            let operation = self.operation(version);
            if let Some(header) = opened.header {
                self.check_header(header, opened.ns, operation, entry)
                    .map_err(refuse)?;
            }
            let asked_action = match version {
                Version::Soap11 => soap_action.map(unquoted),
                Version::Soap12 => content_action(content_type),
            };
            if let Some(found) = asked_action.filter(|found| !found.is_empty()) {
                if found != operation.soap_action {
                    return Err(refuse(Refusal::Action {
                        expected: operation.soap_action.clone(),
                        found,
                    }));
                }
            }
            let mut bodies = opened
                .envelope
                .children()
                .filter(|node| node.has_tag_name((opened.ns, "Body")));
            let (Some(body), None) = (bodies.next(), bodies.next()) else {
                return Err(refuse(Refusal::NotSoap));
            };
            let expected = operation
                .input
                .body
                .as_ref()
                .expect("the operation of a flow has a body");
            let first = body.children().find(Node::is_element);
            let found_name = first.map(|node| node.tag_name());
            let is_expected = found_name.is_some_and(|name| {
                name.name() == expected.name.local
                    && name.namespace() == expected.name.ns.as_deref()
            });
            let Some(first) = first.filter(|_| is_expected) else {
                return Err(refuse(Refusal::Body {
                    expected: expected.name.local.clone(),
                    found: found_name.map_or(String::new(), |name| name.name().to_string()),
                }));
            };
            let input = Reading::new(&self.description.types)
                .message(expected, first)
                .map_err(|error| refuse(Refusal::Read(error)))?;
            Ok(Asked {
                version,
                input,
                message_id: message_id.clone(),
            })
        })
    }

    /// Refuses what this service would not honour: a header it has to
    /// understand and does not, an answer sent elsewhere, another action.
    fn check_header(
        &self,
        header: Node<'_, '_>,
        ns: &str,
        operation: &Operation,
        entry: Entry,
    ) -> Result<(), Refusal> {
        for part in header.children().filter(Node::is_element) {
            let name = part.tag_name();
            if name.namespace() == Some(WSSE) && name.name() == "Security" {
                match entry {
                    // Understood: it let the asker in.
                    Entry::Login => continue,
                    Entry::Outside => return Err(Refusal::Login(LoginError::Twice)),
                }
            }
            if name.namespace() == Some(addressing::NS) {
                match name.name() {
                    "ReplyTo" | "FaultTo" => {
                        let address = part
                            .children()
                            .find(|node| node.has_tag_name((addressing::NS, "Address")))
                            .map(|node| text(node).trim().to_string())
                            .unwrap_or_default();
                        if !matches!(address.as_str(), "" | ANONYMOUS | NONE) {
                            return Err(Refusal::OnlyAnonymous(address));
                        }
                    }
                    "Action" => {
                        let found = text(part).trim().to_string();
                        if found != operation.action {
                            return Err(Refusal::Action {
                                expected: operation.action.clone(),
                                found,
                            });
                        }
                    }
                    _ => {}
                }
                continue;
            }
            let must = matches!(
                part.attribute((ns, "mustUnderstand")).map(str::trim),
                Some("1" | "true")
            );
            if must {
                return Err(Refusal::MustUnderstand(name.name().to_string()));
            }
        }
        Ok(())
    }

    /// The answer with the result of the flow.
    pub fn answer(&self, asked: &Asked, result: &Value) -> Result<Answer, ValueError> {
        let version = asked.version;
        let operation = self.operation(version);
        let output = operation
            .output
            .as_ref()
            .and_then(|output| output.body.as_ref())
            .expect("the operation of a flow answers");
        let empty = Value::Object(Map::new());
        let result = if result.is_null() { &empty } else { result };
        let content = value::write(&self.description.types, output, result)?;
        let mut envelope = Element::of(version.ns(), "Envelope");
        if let Some(id) = &asked.message_id {
            let action = format!("{}:{OPERATION}Response", self.target);
            envelope = envelope.with(reply_header(version, &action, id));
        }
        let body = Element::of(version.ns(), "Body").with(content);
        Ok(Answer {
            status: 200,
            content_type: content_type(version),
            body: envelope.with(body).document(),
        })
    }

    /// The fault for a question this service refused.
    pub fn refused(&self, refused: &Refused) -> Answer {
        refusal_fault(&self.target, refused)
    }

    /// The fault for a question that was taken and then did not succeed.
    pub fn failed(&self, asked: &Asked, failure: &Failure<'_>) -> Answer {
        let code = if failure.about_request {
            Code::Sender
        } else {
            Code::Receiver
        };
        fault(
            &self.target,
            asked.version,
            asked.message_id.as_deref(),
            code,
            None,
            failure.reason,
            failure.event,
        )
    }
}

/// Reads the login of a question before anybody knows which service it asks,
/// so that only an asker let in learns whether the service is there.
pub fn login(content_type: &str, bytes: &[u8], now: DateTime<Utc>) -> Result<Signed, Refused> {
    envelope(content_type, bytes, |opened| {
        let refuse = |error| Refused {
            version: opened.version,
            message_id: opened.message_id.clone(),
            refusal: Refusal::Login(error),
        };
        let mut found = opened
            .header
            .into_iter()
            .flat_map(|header| header.children())
            .filter(|node| node.has_tag_name((WSSE, "Security")));
        let security = match (found.next(), found.next()) {
            (Some(security), None) => security,
            (None, _) => return Err(refuse(LoginError::Missing)),
            (Some(_), Some(_)) => return Err(refuse(LoginError::Unsupported)),
        };
        let login = security::login(security, now).map_err(refuse)?;
        Ok(Signed {
            version: opened.version,
            message_id: opened.message_id.clone(),
            login,
        })
    })
}

/// The fault for a question refused before anybody knew which service it asks.
pub fn refused_unnamed(refused: &Refused) -> Answer {
    refusal_fault(NO_SERVICE, refused)
}

/// The envelope of a message, read.
struct Opened<'a, 'input> {
    envelope: Node<'a, 'input>,
    version: Version,
    ns: &'a str,
    header: Option<Node<'a, 'input>>,
    message_id: Option<String>,
}

/// Reads the envelope of a message and hands it to `then`.
fn envelope<T>(
    content_type: &str,
    bytes: &[u8],
    then: impl FnOnce(Opened<'_, '_>) -> Result<T, Refused>,
) -> Result<T, Refused> {
    let kind = content_type.trim_start().to_ascii_lowercase();
    let guessed = if kind.starts_with("application/soap+xml") {
        Version::Soap12
    } else {
        Version::Soap11
    };
    let refused = |refusal| Refused {
        version: guessed,
        message_id: None,
        refusal,
    };
    if kind.starts_with("multipart/") {
        return Err(refused(Refusal::Attachments));
    }
    let source = read::decode(bytes, charset(content_type), &MESSAGE)
        .map_err(|error| refused(Refusal::Read(error)))?;
    let document = read::parse(&source, &MESSAGE).map_err(|error| refused(Refusal::Read(error)))?;
    let envelope = document.root_element();
    let ns = envelope.tag_name().namespace().unwrap_or_default();
    let version = match ns {
        SOAP_11 => Version::Soap11,
        SOAP_12 => Version::Soap12,
        _ => return Err(refused(Refusal::NotSoap)),
    };
    if envelope.tag_name().name() != "Envelope" {
        return Err(refused(Refusal::NotSoap));
    }
    let header = envelope
        .children()
        .find(|node| node.has_tag_name((ns, "Header")));
    let message_id = header.and_then(|header| addressed(header, "MessageID"));
    then(Opened {
        envelope,
        version,
        ns,
        header,
        message_id,
    })
}

fn refusal_fault(target: &str, refused: &Refused) -> Answer {
    let (code, subcode) = match &refused.refusal {
        Refusal::NotSoap => (Code::VersionMismatch, None),
        Refusal::MustUnderstand(_) => (Code::MustUnderstand, None),
        Refusal::OnlyAnonymous(_) => (
            Code::Sender,
            Some((addressing::NS, "OnlyAnonymousAddressSupported")),
        ),
        Refusal::Action { .. } => (Code::Sender, Some((addressing::NS, "ActionNotSupported"))),
        Refusal::Login(error) => (Code::Sender, Some((WSSE, error.code()))),
        Refusal::Read(_) | Refusal::Attachments | Refusal::Body { .. } => (Code::Sender, None),
    };
    let reason = refused.refusal.to_string();
    fault(
        target,
        refused.version,
        refused.message_id.as_deref(),
        code,
        subcode,
        &reason,
        None,
    )
}

fn fault(
    target: &str,
    version: Version,
    message_id: Option<&str>,
    code: Code,
    subcode: Option<(&str, &str)>,
    reason: &str,
    event: Option<&str>,
) -> Answer {
    let tns = escape(target);
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = write!(
        out,
        "<soap:Envelope xmlns:soap=\"{}\" xmlns:wsa=\"{}\" xmlns:wsse=\"{}\" xmlns:tns=\"{tns}\">",
        version.ns(),
        addressing::NS,
        WSSE
    );
    if let Some(id) = message_id {
        let _ = write!(
            out,
            "<soap:Header><wsa:Action>{}</wsa:Action><wsa:MessageID>{}</wsa:MessageID>\
                 <wsa:RelatesTo>{}</wsa:RelatesTo><wsa:To>{ANONYMOUS}</wsa:To></soap:Header>",
            FAULT_ACTION,
            escape(&addressing::message_id()),
            escape(id)
        );
    }
    let prefixed = |(ns, local): (&str, &str)| {
        let prefix = if ns == WSSE { "wsse" } else { "wsa" };
        format!("{prefix}:{local}")
    };
    let detail = event.map(|event| {
        format!(
            "<tns:Failure><tns:event>{}</tns:event></tns:Failure>",
            escape(event)
        )
    });
    let reason = escape(reason);
    out.push_str("<soap:Body><soap:Fault>");
    match version {
        Version::Soap11 => {
            // WS-Addressing puts its own code in place of the general one.
            let code = subcode.map_or_else(|| format!("soap:{}", code.v11()), prefixed);
            let _ = write!(
                out,
                "<faultcode>{code}</faultcode><faultstring xml:lang=\"en\">{reason}</faultstring>"
            );
            if let Some(detail) = detail {
                let _ = write!(out, "<detail>{detail}</detail>");
            }
        }
        Version::Soap12 => {
            let _ = write!(
                out,
                "<soap:Code><soap:Value>soap:{}</soap:Value>",
                code.v12()
            );
            if let Some(subcode) = subcode {
                let _ = write!(
                    out,
                    "<soap:Subcode><soap:Value>{}</soap:Value></soap:Subcode>",
                    prefixed(subcode)
                );
            }
            let _ = write!(
                    out,
                    "</soap:Code><soap:Reason><soap:Text xml:lang=\"en\">{reason}</soap:Text></soap:Reason>"
                );
            if let Some(detail) = detail {
                let _ = write!(out, "<soap:Detail>{detail}</soap:Detail>");
            }
        }
    }
    out.push_str("</soap:Fault></soap:Body></soap:Envelope>");
    let status = match (version, code) {
        (Version::Soap12, Code::Sender) => 400,
        _ => 500,
    };
    Answer {
        status,
        content_type: content_type(version),
        body: out,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Code {
    VersionMismatch,
    MustUnderstand,
    Sender,
    Receiver,
}

impl Code {
    fn v11(self) -> &'static str {
        match self {
            Code::VersionMismatch => "VersionMismatch",
            Code::MustUnderstand => "MustUnderstand",
            Code::Sender => "Client",
            Code::Receiver => "Server",
        }
    }

    fn v12(self) -> &'static str {
        match self {
            Code::VersionMismatch => "VersionMismatch",
            Code::MustUnderstand => "MustUnderstand",
            Code::Sender => "Sender",
            Code::Receiver => "Receiver",
        }
    }
}

fn content_type(version: Version) -> String {
    match version {
        Version::Soap11 => "text/xml; charset=utf-8",
        Version::Soap12 => "application/soap+xml; charset=utf-8",
    }
    .to_string()
}

fn reply_header(version: Version, action: &str, relates_to: &str) -> Element {
    let header = |name: &str, value: &str| Element::of(addressing::NS, name).text(value);
    Element::of(version.ns(), "Header")
        .with(header("Action", action))
        .with(header("MessageID", &addressing::message_id()))
        .with(header("RelatesTo", relates_to))
        .with(header("To", ANONYMOUS))
}

/// The text of a WS-Addressing header.
fn addressed(header: Node<'_, '_>, name: &str) -> Option<String> {
    header
        .children()
        .find(|node| node.has_tag_name((addressing::NS, name)))
        .map(|node| text(node).trim().to_string())
        .filter(|value| !value.is_empty())
}

fn unquoted(value: &str) -> String {
    value.trim().trim_matches('"').to_string()
}

/// The `action` parameter of a SOAP 1.2 content type.
fn content_action(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("action")
            .then(|| unquoted(value))
    })
}

/// The namespace of a flow: its published name in a URN.
fn target(name: &str) -> String {
    let mut out = String::from("urn:tentaflow:flow:");
    for byte in name.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' => out.push(byte as char),
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

fn wsdl(offer: &Offer<'_>, target: &str) -> Result<String, OfferError> {
    let mut types = Types { fields: 0 };
    let mut input = String::new();
    types.record(offer.input, "", 0, Side::Input, &mut input)?;
    let mut output = String::new();
    types.record(offer.output, "", 0, Side::Result, &mut output)?;
    let tns = escape(target);
    let action = format!("{tns}:{OPERATION}");
    let doc = match (offer.title.trim(), offer.doc.trim()) {
        ("", doc) => doc.to_string(),
        (title, "") => title.to_string(),
        (title, doc) => format!("{title}: {doc}"),
    };
    let doc = escape(&doc);
    let address = escape(offer.address);
    let binding = |name: &str, ns_prefix: &str| {
        format!(
            "<wsdl:binding name=\"{name}\" type=\"tns:Flow\">\
             <{ns_prefix}:binding style=\"document\" transport=\"{HTTP}\"/>\
             <wsdl:operation name=\"{OPERATION}\">\
             <{ns_prefix}:operation soapAction=\"{action}\" style=\"document\"/>\
             <wsdl:input><{ns_prefix}:body use=\"literal\"/></wsdl:input>\
             <wsdl:output><{ns_prefix}:body use=\"literal\"/></wsdl:output>\
             <wsdl:fault name=\"Failure\"><{ns_prefix}:fault name=\"Failure\" use=\"literal\"/></wsdl:fault>\
             </wsdl:operation></wsdl:binding>"
        )
    };
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = write!(
        out,
        "<wsdl:definitions name=\"{SERVICE}\" targetNamespace=\"{tns}\" xmlns:wsdl=\"{WSDL}\" \
         xmlns:soap=\"{BINDING_11}\" xmlns:soap12=\"{BINDING_12}\" xmlns:xs=\"{XSD}\" \
         xmlns:wsam=\"{WSAM}\" xmlns:tns=\"{tns}\">"
    );
    if !doc.is_empty() {
        let _ = write!(out, "<wsdl:documentation>{doc}</wsdl:documentation>");
    }
    let _ = write!(
        out,
        "<wsdl:types><xs:schema targetNamespace=\"{tns}\" elementFormDefault=\"qualified\">\
         <xs:element name=\"{OPERATION}\">{input}</xs:element>\
         <xs:element name=\"{OPERATION}Response\">{output}</xs:element>\
         <xs:element name=\"Failure\"><xs:annotation><xs:documentation>The number under which \
         the rest of a failure is in the records of the service.</xs:documentation></xs:annotation>\
         <xs:complexType><xs:sequence><xs:element name=\"event\" type=\"xs:string\" minOccurs=\"0\"/>\
         </xs:sequence></xs:complexType></xs:element>\
         </xs:schema></wsdl:types>\
         <wsdl:message name=\"{OPERATION}Request\"><wsdl:part name=\"parameters\" element=\"tns:{OPERATION}\"/></wsdl:message>\
         <wsdl:message name=\"{OPERATION}Response\"><wsdl:part name=\"parameters\" element=\"tns:{OPERATION}Response\"/></wsdl:message>\
         <wsdl:message name=\"Failure\"><wsdl:part name=\"detail\" element=\"tns:Failure\"/></wsdl:message>\
         <wsdl:portType name=\"Flow\"><wsdl:operation name=\"{OPERATION}\">"
    );
    if !doc.is_empty() {
        let _ = write!(out, "<wsdl:documentation>{doc}</wsdl:documentation>");
    }
    let _ = write!(
        out,
        "<wsdl:input message=\"tns:{OPERATION}Request\" wsam:Action=\"{action}\"/>\
         <wsdl:output message=\"tns:{OPERATION}Response\" wsam:Action=\"{action}Response\"/>\
         <wsdl:fault name=\"Failure\" message=\"tns:Failure\" wsam:Action=\"{FAULT_ACTION}\"/>\
         </wsdl:operation></wsdl:portType>{}{}\
         <wsdl:service name=\"{SERVICE}\">\
         <wsdl:port name=\"{PORT_11}\" binding=\"tns:{PORT_11}\"><soap:address location=\"{address}\"/></wsdl:port>\
         <wsdl:port name=\"{PORT_12}\" binding=\"tns:{PORT_12}\"><soap12:address location=\"{address}\"/></wsdl:port>\
         </wsdl:service></wsdl:definitions>",
        binding(PORT_11, "soap"),
        binding(PORT_12, "soap12"),
    );
    Ok(out)
}

/// The XSD of the fields, written as they are met.
struct Types {
    fields: usize,
}

impl Types {
    /// An object with fields: an anonymous complex type with them in order.
    fn record(
        &mut self,
        schema: &Value,
        path: &str,
        depth: usize,
        side: Side,
        out: &mut String,
    ) -> Result<(), OfferError> {
        if depth > MAX_DEPTH {
            return Err(OfferError::TooDeep);
        }
        let not_fields = || match path {
            "" => OfferError::NotFields(side),
            path => OfferError::Type(path.to_string()),
        };
        let (kind, _) = kind(schema, path).map_err(|error| match path {
            "" => OfferError::NotFields(side),
            _ => error,
        })?;
        if kind != "object" {
            return Err(not_fields());
        }
        let empty = Map::new();
        let properties = match schema.get("properties") {
            None => &empty,
            Some(Value::Object(properties)) => properties,
            Some(_) => return Err(not_fields()),
        };
        let required: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        out.push_str("<xs:complexType><xs:sequence>");
        for (name, field) in properties {
            let path = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            if !is_name(name) || TAKEN.contains(&name.as_str()) {
                return Err(OfferError::Name(path));
            }
            self.fields += 1;
            if self.fields > MAX_FIELDS {
                return Err(OfferError::TooLarge);
            }
            self.element(
                name,
                field,
                required.contains(&name.as_str()),
                &path,
                depth + 1,
                side,
                out,
            )?;
        }
        out.push_str("</xs:sequence></xs:complexType>");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn element(
        &mut self,
        name: &str,
        schema: &Value,
        required: bool,
        path: &str,
        depth: usize,
        side: Side,
        out: &mut String,
    ) -> Result<(), OfferError> {
        if depth > MAX_DEPTH {
            return Err(OfferError::TooDeep);
        }
        let (kind_of, nullable) = kind(schema, path)?;
        let (item, min, max) = if kind_of == "array" {
            let item = schema.get("items").unwrap_or(&Value::Null);
            let (inner, _) = kind(item, path)?;
            if inner == "array" {
                return Err(OfferError::ListOfLists(path.to_string()));
            }
            // A list may be empty unless it has to hold something.
            let at_least = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0);
            let min = u64::from(required && at_least >= 1);
            let max = schema
                .get("maxItems")
                .and_then(Value::as_u64)
                .map_or("unbounded".to_string(), |max| max.max(1).to_string());
            (item, min, max)
        } else {
            (schema, u64::from(required), "1".to_string())
        };
        let (item_kind, item_nullable) = kind(item, path)?;
        let _ = write!(out, "<xs:element name=\"{}\"", escape(name));
        let simple = simple(item, item_kind, path)?;
        if let Some(SimpleType::Named(named)) = &simple {
            let _ = write!(out, " type=\"{named}\"");
        }
        if min != 1 {
            let _ = write!(out, " minOccurs=\"{min}\"");
        }
        if max != "1" {
            let _ = write!(out, " maxOccurs=\"{max}\"");
        }
        if nullable || item_nullable {
            out.push_str(" nillable=\"true\"");
        }
        let doc = doc(schema).or_else(|| doc(item));
        let inline = !matches!(simple, Some(SimpleType::Named(_)));
        if doc.is_none() && !inline {
            out.push_str("/>");
            return Ok(());
        }
        out.push('>');
        if let Some(doc) = doc {
            let _ = write!(
                out,
                "<xs:annotation><xs:documentation>{}</xs:documentation></xs:annotation>",
                escape(doc)
            );
        }
        match simple {
            Some(SimpleType::Named(_)) => {}
            Some(SimpleType::Choices(choices)) => {
                out.push_str("<xs:simpleType><xs:restriction base=\"xs:string\">");
                for choice in choices {
                    let _ = write!(out, "<xs:enumeration value=\"{}\"/>", escape(&choice));
                }
                out.push_str("</xs:restriction></xs:simpleType>");
            }
            None => self.record(item, path, depth, side, out)?,
        }
        out.push_str("</xs:element>");
        Ok(())
    }
}

enum SimpleType {
    Named(&'static str),
    Choices(Vec<String>),
}

/// The XSD type of a plain value, `None` for an object.
fn simple(schema: &Value, kind: &str, path: &str) -> Result<Option<SimpleType>, OfferError> {
    let named = match kind {
        "object" => return Ok(None),
        "string" => {
            let choices: Option<Vec<String>> =
                schema.get("enum").and_then(Value::as_array).map(|choices| {
                    choices
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
            if let Some(choices) = choices.filter(|choices| !choices.is_empty()) {
                return Ok(Some(SimpleType::Choices(choices)));
            }
            let base64 = schema.get("contentEncoding").and_then(Value::as_str) == Some("base64");
            match schema.get("format").and_then(Value::as_str) {
                _ if base64 => "xs:base64Binary",
                Some("date") => "xs:date",
                Some("date-time") => "xs:dateTime",
                Some("time") => "xs:time",
                Some("uri") => "xs:anyURI",
                _ => "xs:string",
            }
        }
        "integer" => "xs:long",
        "number" => "xs:decimal",
        "boolean" => "xs:boolean",
        _ => return Err(OfferError::Type(path.to_string())),
    };
    Ok(Some(SimpleType::Named(named)))
}

/// The type a description gives a value, and whether it may be `null`.
fn kind<'s>(schema: &'s Value, path: &str) -> Result<(&'s str, bool), OfferError> {
    let Value::Object(schema) = schema else {
        return Err(OfferError::Type(path.to_string()));
    };
    if ["$ref", "oneOf", "anyOf", "allOf", "not"]
        .iter()
        .any(|key| schema.contains_key(*key))
    {
        return Err(OfferError::Composite(path.to_string()));
    }
    match schema.get("type") {
        Some(Value::String(kind)) if kind != "null" => Ok((kind.as_str(), false)),
        Some(Value::Array(kinds)) => {
            let mut named = kinds.iter().filter_map(Value::as_str);
            let nullable = kinds.iter().any(|kind| kind == "null");
            let mut real = named.by_ref().filter(|kind| *kind != "null");
            match (real.next(), real.next()) {
                (Some(kind), None) => Ok((kind, nullable)),
                _ => Err(OfferError::Type(path.to_string())),
            }
        }
        Some(_) => Err(OfferError::Type(path.to_string())),
        None if schema.contains_key("properties") => Ok(("object", false)),
        None if schema.contains_key("items") => Ok(("array", false)),
        None if schema
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|choices| !choices.is_empty() && choices.iter().all(Value::is_string)) =>
        {
            Ok(("string", false))
        }
        None => Err(OfferError::Type(path.to_string())),
    }
}

fn doc(schema: &Value) -> Option<&str> {
    ["description", "title"]
        .iter()
        .find_map(|key| schema.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|doc| !doc.is_empty())
}

/// An XML name without a prefix (NCName).
fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}
