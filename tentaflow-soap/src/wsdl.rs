//! What a service offers, from its WSDL 1.1: endpoints with their operations.
//!
//! Read are the bindings people meet: SOAP 1.1 and 1.2 over HTTP, document and
//! rpc style with literal messages. An operation described in another way is
//! only named in `skipped`, the rest of the service stays usable.

use std::collections::{HashMap, HashSet};

use roxmltree::Node;

use crate::files::{find, parse, reference, DescriptionError, File, WSDL, XSD};
use crate::message::Version;
use crate::policy::Needs;
use crate::schema::{qname, words, Builder, Element, Index, QName, Types};

type Xml<'a> = Node<'a, 'a>;
type Name<'a> = (Option<&'a str>, &'a str);

const BINDING_11: &str = "http://schemas.xmlsoap.org/wsdl/soap/";
const BINDING_12: &str = "http://schemas.xmlsoap.org/wsdl/soap12/";
/// The names of HTTP as the way messages travel.
const HTTP: &[&str] = &[
    "http://schemas.xmlsoap.org/soap/http",
    "http://www.w3.org/2003/05/soap/bindings/HTTP/",
];
const ACTION: &[&str] = &[
    "http://www.w3.org/2007/05/addressing/metadata",
    "http://www.w3.org/2006/05/addressing/wsdl",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    pub endpoints: Vec<Endpoint>,
    pub types: Types,
}

/// One address with one version of SOAP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub service: String,
    pub port: String,
    pub doc: String,
    /// As the description gives it; may be empty or lead inside a foreign
    /// network.
    pub address: String,
    pub version: Version,
    pub needs: Needs,
    pub operations: Vec<Operation>,
    /// Operations that cannot be called.
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    pub name: String,
    pub doc: String,
    pub soap_action: String,
    /// The WS-Addressing action of the request.
    pub action: String,
    pub input: Message,
    /// `None` for a message nobody answers.
    pub output: Option<Message>,
    /// The elements a fault may explain itself with.
    pub faults: Vec<Element>,
}

/// What stands in the envelope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub body: Option<Element>,
    pub headers: Vec<Element>,
}

impl Description {
    /// Reads the files of a description; the first one is its start.
    pub fn read(files: &[File]) -> Result<Description, DescriptionError> {
        let documents: Vec<_> = files.iter().map(parse).collect::<Result<_, _>>()?;
        let roots: Vec<Xml<'_>> = documents.iter().map(|doc| doc.root_element()).collect();
        let mut parts = Parts {
            files,
            roots: &roots,
            seen: HashSet::new(),
            seen_schemas: HashSet::new(),
            index: Index::default(),
            definitions: HashMap::new(),
            services: Vec::new(),
        };
        parts.definitions(0);
        let Parts {
            index,
            definitions,
            services,
            ..
        } = parts;
        let mut reader = Reader {
            definitions,
            builder: Builder::new(index),
        };
        let mut endpoints = Vec::new();
        for service in services {
            for port in children(service, "port") {
                endpoints.extend(reader.endpoint(service, port));
            }
        }
        endpoints.retain(|endpoint| !endpoint.operations.is_empty());
        if endpoints.is_empty() {
            return Err(DescriptionError::NoSoap);
        }
        Ok(Description {
            endpoints,
            types: reader.builder.finish()?,
        })
    }

    /// The endpoint of a name, or the first one that asks for nothing unknown.
    pub fn endpoint(&self, port: &str) -> Option<&Endpoint> {
        if !port.is_empty() {
            return self.endpoints.iter().find(|endpoint| endpoint.port == port);
        }
        let known = |endpoint: &&Endpoint| endpoint.needs.other.is_empty();
        self.endpoints.iter().find(known).or(self.endpoints.first())
    }
}

impl Endpoint {
    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.operations
            .iter()
            .find(|operation| operation.name == name)
    }
}

/// Everything the files declare, under its name.
struct Parts<'a> {
    files: &'a [File],
    roots: &'a [Xml<'a>],
    seen: HashSet<usize>,
    /// Schemas already read, each with the namespace it was read for.
    seen_schemas: HashSet<(usize, Option<&'a str>)>,
    index: Index<'a>,
    /// Messages, port types and bindings: `(kind, name)`.
    definitions: HashMap<(&'a str, Name<'a>), Xml<'a>>,
    services: Vec<Xml<'a>>,
}

impl<'a> Parts<'a> {
    fn definitions(&mut self, file: usize) {
        let mut waiting = vec![file];
        while let Some(file) = waiting.pop() {
            let root = self.roots[file];
            if root.has_tag_name((XSD, "schema")) {
                self.schema(file, root, root.attribute("targetNamespace"));
                continue;
            }
            if !self.seen.insert(file) {
                continue;
            }
            let target = root.attribute("targetNamespace");
            for node in root
                .children()
                .filter(|node| node.tag_name().namespace() == Some(WSDL))
            {
                let kind = node.tag_name().name();
                match kind {
                    "import" => waiting.extend(self.other(file, node)),
                    "types" => {
                        for schema in node.children().filter(|n| n.has_tag_name((XSD, "schema"))) {
                            self.schema(file, schema, schema.attribute("targetNamespace"));
                        }
                    }
                    "service" => self.services.push(node),
                    _ => {
                        if let Some(name) = node.attribute("name") {
                            self.definitions
                                .entry((kind, (target, name)))
                                .or_insert(node);
                        }
                    }
                }
            }
        }
    }

    fn other(&self, file: usize, node: Xml<'a>) -> Option<usize> {
        let place = reference(node).filter(|place| !place.is_empty())?;
        find(self.files, &self.files[file].location, place)
    }

    fn schema(&mut self, file: usize, schema: Xml<'a>, target: Option<&'a str>) {
        let mut waiting = vec![(file, schema, target)];
        while let Some((file, schema, target)) = waiting.pop() {
            let is_whole_file = self.roots[file] == schema;
            if is_whole_file && !self.seen_schemas.insert((file, target)) {
                continue;
            }
            self.index.add(schema, target);
            for node in schema
                .children()
                .filter(|node| node.tag_name().namespace() == Some(XSD))
            {
                let Some(other) = self.other(file, node) else {
                    continue;
                };
                let root = self.roots[other];
                let own = root.attribute("targetNamespace");
                let imported = node.tag_name().name() == "import";
                waiting.push((other, root, if imported { own } else { own.or(target) }));
            }
        }
    }
}

/// The message cannot be written or read by this crate.
struct Skipped;

struct Reader<'a> {
    definitions: HashMap<(&'a str, Name<'a>), Xml<'a>>,
    builder: Builder<'a>,
}

impl<'a> Reader<'a> {
    /// What an attribute such as `binding="tns:UslugaSoap"` names.
    fn named(&self, node: Xml<'a>, kind: &'static str) -> Option<Xml<'a>> {
        let attribute = if kind == "portType" { "type" } else { kind };
        let name = qname(node, node.attribute(attribute)?)?;
        self.definitions.get(&(kind, name)).copied()
    }

    fn endpoint(&mut self, service: Xml<'a>, port: Xml<'a>) -> Option<Endpoint> {
        let binding = self.named(port, "binding")?;
        let (version, soap) = [(Version::Soap11, BINDING_11), (Version::Soap12, BINDING_12)]
            .into_iter()
            .find_map(|(version, ns)| Some((version, element(binding, ns, "binding")?)))?;
        if !HTTP.contains(&soap.attribute("transport").unwrap_or(HTTP[0])) {
            return None;
        }
        let interface = self.named(binding, "portType")?;
        let ns = soap.tag_name().namespace().unwrap_or_default();
        let address = element(port, ns, "address").and_then(|node| node.attribute("location"));
        let bound: Vec<_> = children(binding, "operation").collect();
        let messages = bound.iter().flat_map(|operation| operation.children());
        let policies = [port, binding]
            .into_iter()
            .chain(bound.iter().copied())
            .chain(messages);
        let mut endpoint = Endpoint {
            service: name_of(service),
            port: name_of(port),
            doc: Some(doc(service))
                .filter(|doc| !doc.is_empty())
                .unwrap_or_else(|| doc(interface)),
            address: address.unwrap_or_default().trim().to_string(),
            version,
            needs: Needs::of(policies),
            operations: Vec::new(),
            skipped: Vec::new(),
        };
        let style = soap.attribute("style").unwrap_or("document");
        for operation in bound {
            let name = name_of(operation);
            let known = endpoint.operation(&name).is_some();
            match self.operation(interface, operation, ns, style) {
                Ok(operation) if !known => endpoint.operations.push(operation),
                _ => endpoint.skipped.push(name),
            }
        }
        Some(endpoint)
    }

    fn operation(
        &mut self,
        interface: Xml<'a>,
        bound: Xml<'a>,
        ns: &str,
        style: &'a str,
    ) -> Result<Operation, Skipped> {
        let name = name_of(bound);
        let declared = children(interface, "operation").find(|node| name_of(*node) == name);
        let declared = declared.ok_or(Skipped)?;
        let soap = element(bound, ns, "operation");
        let style = soap
            .and_then(|soap| soap.attribute("style"))
            .unwrap_or(style);
        let soap_action = soap
            .and_then(|soap| soap.attribute("soapAction"))
            .unwrap_or_default();
        let input = child(declared, "input").ok_or(Skipped)?;
        let output = child(declared, "output");
        // The service calls first; there is nobody to answer it.
        if output.is_some_and(|output| output.range().start < input.range().start) {
            return Err(Skipped);
        }
        let mut faults: Vec<Element> = Vec::new();
        for fault in children(declared, "fault") {
            let element = self.parts(fault).and_then(|parts| match parts.as_slice() {
                [part] => self.global(*part),
                _ => Err(Skipped),
            });
            if let Ok(element) = element {
                if !faults.iter().any(|other| other.name == element.name) {
                    faults.push(element);
                }
            }
        }
        Ok(Operation {
            doc: doc(declared),
            soap_action: soap_action.to_string(),
            action: action(interface, declared, input, output.is_some(), soap_action),
            input: self.message(input, child(bound, "input"), ns, style, name.clone())?,
            output: match output {
                Some(output) => {
                    let wrapper = format!("{name}Response");
                    Some(self.message(output, child(bound, "output"), ns, style, wrapper)?)
                }
                None => None,
            },
            faults,
            name,
        })
    }

    fn parts(&self, node: Xml<'a>) -> Result<Vec<Xml<'a>>, Skipped> {
        let message = self.named(node, "message").ok_or(Skipped)?;
        Ok(children(message, "part").collect())
    }

    fn global(&mut self, part: Xml<'a>) -> Result<Element, Skipped> {
        let name = part.attribute("element").and_then(|name| qname(part, name));
        name.and_then(|name| self.builder.global_element(name))
            .ok_or(Skipped)
    }

    fn message(
        &mut self,
        declared: Xml<'a>,
        bound: Option<Xml<'a>>,
        ns: &str,
        style: &str,
        wrapper: String,
    ) -> Result<Message, Skipped> {
        let bound = bound.ok_or(Skipped)?;
        // Without a body of its own the message has parts next to the envelope.
        let body = element(bound, ns, "body").ok_or(Skipped)?;
        if body.attribute("use").unwrap_or("literal") != "literal" {
            return Err(Skipped);
        }
        let mut parts = self.parts(declared)?;
        if let Some(chosen) = body.attribute("parts") {
            parts.retain(|part| chosen.split_whitespace().any(|name| name == name_of(*part)));
        }
        let mut headers = Vec::new();
        for header in bound
            .children()
            .filter(|node| node.has_tag_name((ns, "header")))
        {
            let name = header.attribute("part").unwrap_or_default();
            let part = self
                .parts(header)?
                .into_iter()
                .find(|part| name_of(*part) == name);
            let part = part.ok_or(Skipped)?;
            parts.retain(|other| *other != part);
            headers.push(self.global(part)?);
        }
        let body = if style == "rpc" {
            let mut parameters = Vec::new();
            for part in parts {
                let ty = part.attribute("type").and_then(|name| qname(part, name));
                let ty = self.builder.named(ty.ok_or(Skipped)?);
                let mut parameter = Element::once(QName::new("", &name_of(part)), ty);
                parameter.doc = doc(part);
                parameters.push(parameter);
            }
            let name = QName::new(body.attribute("namespace").unwrap_or_default(), &wrapper);
            Some(self.builder.wrapper(name, parameters))
        } else {
            match parts.as_slice() {
                [] => None,
                [part] => Some(self.global(*part)?),
                _ => return Err(Skipped),
            }
        };
        Ok(Message { body, headers })
    }
}

/// The action WS-Addressing sends: named in the description, the same as the
/// SOAP action, or put together from the names.
fn action(
    interface: Xml<'_>,
    operation: Xml<'_>,
    input: Xml<'_>,
    answered: bool,
    soap_action: &str,
) -> String {
    let named = ACTION
        .iter()
        .find_map(|ns| input.attribute((*ns, "Action")));
    if let Some(action) = named
        .or(Some(soap_action))
        .filter(|action| !action.is_empty())
    {
        return action.to_string();
    }
    let root = interface.document().root_element();
    let target = root.attribute("targetNamespace").unwrap_or_default();
    let between = if target.starts_with("urn:") { ":" } else { "/" };
    let input = match input.attribute("name") {
        Some(name) => name.to_string(),
        None => format!(
            "{}{}",
            name_of(operation),
            if answered { "Request" } else { "" }
        ),
    };
    let target = target.strip_suffix(between).unwrap_or(target);
    [target, &name_of(interface), &input].join(between)
}

fn name_of(node: Xml<'_>) -> String {
    node.attribute("name").unwrap_or_default().to_string()
}

fn children<'a>(node: Xml<'a>, name: &'static str) -> impl Iterator<Item = Xml<'a>> {
    node.children()
        .filter(move |child| child.has_tag_name((WSDL, name)))
}

fn child<'a>(node: Xml<'a>, name: &'static str) -> Option<Xml<'a>> {
    children(node, name).next()
}

fn element<'a>(node: Xml<'a>, ns: &str, name: &str) -> Option<Xml<'a>> {
    node.children().find(|child| child.has_tag_name((ns, name)))
}

fn doc(node: Xml<'_>) -> String {
    child(node, "documentation").map_or(String::new(), words)
}
