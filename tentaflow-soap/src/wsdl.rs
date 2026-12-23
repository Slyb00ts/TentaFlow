//! What a service offers, from its WSDL 1.1: endpoints with their operations.
//!
//! Read are the bindings people meet: SOAP 1.1 and 1.2 over HTTP, document and
//! rpc style with literal messages. An operation described in another way is
//! only named in `skipped`, the rest of the service stays usable.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use roxmltree::Node;

use crate::files::{find, parse, reference, DescriptionError, File, WSDL, XSD};
use crate::message::Version;
use crate::policy::{Needs, Policies};
use crate::schema::{qname, weight, words, Builder, Element, Index, QName, Types};
use crate::work::Work;

type Xml<'a> = Node<'a, 'a>;
type Name<'a> = (Option<&'a str>, &'a str);

const BINDING_11: &str = "http://schemas.xmlsoap.org/wsdl/soap/";
const BINDING_12: &str = "http://schemas.xmlsoap.org/wsdl/soap12/";
/// The names of HTTP as the way messages travel.
const HTTP: &[&str] = &[
    "http://schemas.xmlsoap.org/soap/http",
    "http://www.w3.org/2003/05/soap/bindings/HTTP/",
];
/// What a whole description may cost to read. The ones of Microsoft Exchange
/// and eBay, among the largest in use, cost less than a third of it.
const MAX_WORK: usize = 300_000;
const MAX_PORTS: usize = 100;
/// In all ports together.
const MAX_OPERATIONS: usize = 5_000;
/// Headers of a message and kinds of faults of an operation.
const MAX_PARTS: usize = 100;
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
        let work = Rc::new(Work::new(MAX_WORK));
        let mut parts = Parts {
            files,
            work: work.clone(),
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
            builder: Builder::new(index, work.clone()),
            policies: Policies::new(&roots),
            work,
            operations: 0,
        };
        let ports: Vec<_> = services
            .into_iter()
            .flat_map(|service| children(service, "port").map(move |port| (service, port)))
            .collect();
        if ports.len() > MAX_PORTS {
            return Err(DescriptionError::TooLarge);
        }
        let mut endpoints = Vec::new();
        for (service, port) in ports {
            endpoints.extend(reader.endpoint(service, port)?);
        }
        endpoints.retain(|endpoint| !endpoint.operations.is_empty());
        let types = reader.builder.finish()?;
        if endpoints.is_empty() {
            return Err(DescriptionError::NoSoap);
        }
        Ok(Description { endpoints, types })
    }

    /// The endpoint of a name, or the one that asks for the least: nothing
    /// unknown and, if there is a choice, no signature and no encryption.
    pub fn endpoint(&self, port: &str) -> Option<&Endpoint> {
        if !port.is_empty() {
            return self.endpoints.iter().find(|endpoint| endpoint.port == port);
        }
        self.endpoints.iter().min_by_key(|endpoint| {
            let needs = &endpoint.needs;
            (!needs.other.is_empty(), needs.protection())
        })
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
    work: Rc<Work>,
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
    /// Counts reading everything directly inside `node` under the names of
    /// `target`.
    fn enter(&self, node: Xml<'a>, target: Option<&'a str>) -> bool {
        let each = 1 + weight((target, ""));
        self.work.spend(1 + node.children().count() * each)
    }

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
            if !self.enter(root, target) {
                return;
            }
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
            // One file may be used by any number of schemas.
            if !self.enter(schema, target) {
                return;
            }
            self.index.add(schema, target);
            let mut used = HashSet::new();
            for node in schema
                .children()
                .filter(|node| node.tag_name().namespace() == Some(XSD))
            {
                let imported = node.tag_name().name() == "import";
                if !used.insert((imported, reference(node))) {
                    continue;
                }
                let Some(other) = self.other(file, node) else {
                    continue;
                };
                let root = self.roots[other];
                let own = root.attribute("targetNamespace");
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
    policies: Policies<'a>,
    work: Rc<Work>,
    /// Read so far, in every endpoint.
    operations: usize,
}

impl<'a> Reader<'a> {
    /// What an attribute such as `binding="tns:UslugaSoap"` names.
    fn named(&self, node: Xml<'a>, kind: &'static str) -> Option<Xml<'a>> {
        let attribute = if kind == "portType" { "type" } else { kind };
        let name = self.refers(node, attribute)?;
        self.definitions.get(&(kind, name)).copied()
    }

    /// The name in an attribute, to be looked up.
    fn refers(&self, node: Xml<'a>, attribute: &str) -> Option<Name<'a>> {
        let name = qname(node, node.attribute(attribute)?)?;
        self.work.spend(weight(name)).then_some(name)
    }

    /// A copy of something the description says, which counts like everything
    /// else: many operations may share one long text.
    fn copy(&self, text: &str) -> String {
        match self.work.copy(text) {
            true => text.to_string(),
            false => String::new(),
        }
    }

    fn doc(&self, node: Xml<'a>) -> String {
        let Some(doc) = child(node, "documentation") else {
            return String::new();
        };
        match self.work.spend(1 + doc.range().len() / 64) {
            true => words(doc),
            false => String::new(),
        }
    }

    /// The version of a SOAP binding over HTTP, its element and its interface.
    fn soap(&self, binding: Xml<'a>) -> Option<(Version, Xml<'a>, Xml<'a>)> {
        let (version, soap) = [(Version::Soap11, BINDING_11), (Version::Soap12, BINDING_12)]
            .into_iter()
            .find_map(|(version, ns)| Some((version, element(binding, ns, "binding")?)))?;
        let is_http = HTTP.contains(&soap.attribute("transport").unwrap_or(HTTP[0]));
        is_http.then_some((version, soap, self.named(binding, "portType")?))
    }

    /// `None` for a port that is no SOAP over HTTP.
    fn endpoint(
        &mut self,
        service: Xml<'a>,
        port: Xml<'a>,
    ) -> Result<Option<Endpoint>, DescriptionError> {
        let Some(binding) = self.named(port, "binding") else {
            return Ok(None);
        };
        let Some((version, soap, interface)) = self.soap(binding) else {
            return Ok(None);
        };
        let ns = soap.tag_name().namespace().unwrap_or_default();
        let address = element(port, ns, "address").and_then(|node| node.attribute("location"));
        let bound: Vec<_> = children(binding, "operation").collect();
        self.operations += bound.len();
        if self.operations > MAX_OPERATIONS {
            return Err(DescriptionError::TooLarge);
        }
        let messages = bound.iter().flat_map(|operation| operation.children());
        let policies = [port, binding]
            .into_iter()
            .chain(bound.iter().copied())
            .chain(messages);
        let mut endpoint = Endpoint {
            service: self.copy(name_of(service)),
            port: self.copy(name_of(port)),
            doc: Some(self.doc(service))
                .filter(|doc| !doc.is_empty())
                .unwrap_or_else(|| self.doc(interface)),
            address: self.copy(address.unwrap_or_default().trim()),
            version,
            needs: self.policies.needs(policies),
            operations: Vec::new(),
            skipped: Vec::new(),
        };
        let style = soap.attribute("style").unwrap_or("document");
        let mut declared = HashMap::new();
        if !self.work.spend(interface.children().count()) {
            return Err(DescriptionError::TooLarge);
        }
        for operation in children(interface, "operation") {
            let name = name_of(operation);
            if !self.work.spend(weight((None, name))) {
                return Err(DescriptionError::TooLarge);
            }
            declared.entry(name).or_insert(operation);
        }
        for operation in bound {
            // An operation is known by its name, so a second one of that name
            // has nothing left to be declared by.
            let name = name_of(operation);
            let declared = declared.remove(name).ok_or(Skipped);
            let read = declared
                .and_then(|declared| self.operation(interface, declared, operation, ns, style));
            if self.work.is_spent() {
                return Err(DescriptionError::TooLarge);
            }
            match read {
                Ok(operation) => endpoint.operations.push(operation),
                Err(Skipped) => endpoint.skipped.push(self.copy(name)),
            }
        }
        Ok(Some(endpoint))
    }

    fn operation(
        &mut self,
        interface: Xml<'a>,
        declared: Xml<'a>,
        bound: Xml<'a>,
        ns: &str,
        style: &'a str,
    ) -> Result<Operation, Skipped> {
        let name = name_of(bound);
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
        // The rest is read all the same, only without its types.
        for fault in children(declared, "fault").take(MAX_PARTS) {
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
            doc: self.doc(declared),
            soap_action: self.copy(soap_action),
            action: self.action(interface, declared, input, output.is_some(), soap_action),
            input: self.message(input, child(bound, "input"), ns, style, name)?,
            output: match output {
                Some(output) => {
                    let wrapper = format!("{name}Response");
                    Some(self.message(output, child(bound, "output"), ns, style, &wrapper)?)
                }
                None => None,
            },
            faults,
            name: self.copy(name),
        })
    }

    fn parts(&self, node: Xml<'a>) -> Result<Vec<Xml<'a>>, Skipped> {
        let message = self.named(node, "message").ok_or(Skipped)?;
        let units = 1 + message.children().count();
        self.work.spend(units).then_some(()).ok_or(Skipped)?;
        Ok(children(message, "part").collect())
    }

    fn global(&mut self, part: Xml<'a>) -> Result<Element, Skipped> {
        let name = self.refers(part, "element").ok_or(Skipped)?;
        self.builder.global_element(name).ok_or(Skipped)
    }

    fn message(
        &mut self,
        declared: Xml<'a>,
        bound: Option<Xml<'a>>,
        ns: &str,
        style: &str,
        wrapper: &str,
    ) -> Result<Message, Skipped> {
        let bound = bound.ok_or(Skipped)?;
        // Without a body of its own the message has parts next to the envelope.
        let body = element(bound, ns, "body").ok_or(Skipped)?;
        if body.attribute("use").unwrap_or("literal") != "literal" {
            return Err(Skipped);
        }
        let mut parts = self.parts(declared)?;
        if let Some(chosen) = body.attribute("parts") {
            self.work.copy(chosen).then_some(()).ok_or(Skipped)?;
            let chosen: HashSet<_> = chosen.split_whitespace().collect();
            parts.retain(|part| chosen.contains(name_of(*part)));
        }
        let mut headers = Vec::new();
        for header in bound
            .children()
            .filter(|node| node.has_tag_name((ns, "header")))
        {
            if headers.len() == MAX_PARTS {
                return Err(Skipped);
            }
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
            let mut parameters: Vec<Element> = Vec::new();
            let mut names = HashSet::new();
            for part in parts {
                if !names.insert(name_of(part)) {
                    return Err(Skipped);
                }
                let ty = self.refers(part, "type").ok_or(Skipped)?;
                let ty = self.builder.named(ty);
                let name = QName::declared("", name_of(part)).ok_or(Skipped)?;
                let mut parameter = Element::once(name, ty);
                parameter.doc = self.doc(part);
                parameters.push(parameter);
            }
            let ns = body.attribute("namespace").unwrap_or_default();
            let name = QName::declared(ns, wrapper).ok_or(Skipped)?;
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

    /// The action WS-Addressing sends: named in the description, the same as
    /// the SOAP action, or put together from the names.
    fn action(
        &self,
        interface: Xml<'a>,
        operation: Xml<'a>,
        input: Xml<'a>,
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
            return self.copy(action);
        }
        let root = interface.document().root_element();
        let target = root.attribute("targetNamespace").unwrap_or_default();
        let between = if target.starts_with("urn:") { ":" } else { "/" };
        let (input, end) = match input.attribute("name") {
            Some(name) => (name, ""),
            None => (name_of(operation), if answered { "Request" } else { "" }),
        };
        let target = target.strip_suffix(between).unwrap_or(target);
        let parts = [target, between, name_of(interface), between, input, end];
        parts.iter().map(|part| self.copy(part)).collect()
    }
}

fn name_of<'a>(node: Xml<'a>) -> &'a str {
    node.attribute("name").unwrap_or_default()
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
