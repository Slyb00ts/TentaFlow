// ============ File: bpmn.rs - bounded BPMN B1 XML import and export ============

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{bail, ensure, Context, Result};
use quick_xml::events::Event;
use quick_xml::name::{QName, ResolveResult};
use quick_xml::{NsReader, XmlVersion};
use tentaflow_protocol::processes::{
    ActivityVerification, VerificationOnFailure, ProcessActivityIo, ProcessApplication, ProcessAssociation, ProcessBodyModeling,
    ProcessCalendarPin, ProcessCallActivity, ProcessCallTarget, ProcessCallableReference,
    ProcessCollaboration, ProcessCoordinatorOutputIo, ProcessDataObject, ProcessDataObjectReference, ProcessDataStore,
    ProcessDataStoreReference, ProcessDiagnostic,
    ProcessDiagram, ProcessEdgeDiagram, ProcessErrorDeclaration, ProcessEscalationDeclaration,
    ProcessExecutableProcess, ProcessFieldSpec, ProcessInputAssociation, ProcessIoDataInput,
    ProcessIoDataOutput, ProcessLane, ProcessLaneSet, ProcessLinkEventDefinition, ProcessMessageDeclaration,
    ProcessMessageFlow,
    ProcessMessageTargetSpec, ProcessModel, ProcessModelingEdge, ProcessModelingShape,
    ProcessMultiInstanceInput, ProcessMultiInstanceMode, ProcessNode, ProcessNodeKind,
    ProcessOutputAssociation, ProcessParticipant, ProcessPoint, ProcessRepeatSpec,
    ProcessRetryBackoff, ProcessRetryPolicy,
    ProcessSequenceFlow, ProcessShape, ProcessSignalDeclaration, ProcessSubProcess,
    ProcessTextAnnotation, ProcessTimerSpec, ProcessWorkCalendar,
    ServiceImplementation,
};

use super::model::{
    validate_interchange_model, validate_timer_spec, validate_variables, EscalationPathError,
    EventGatewayProfileError, MAX_DATA_STORE_CAPACITY, MAX_MODEL_BYTES, MAX_VARIABLE_BYTES,
};

mod camunda;
pub use camunda::{
    declares_camunda_namespace, import_camunda_xml, import_camunda_xml_resolving, CamundaImport,
};

const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
const BPMNDI: &str = "http://www.omg.org/spec/BPMN/20100524/DI";
const DC: &str = "http://www.omg.org/spec/DD/20100524/DC";
const DI: &str = "http://www.omg.org/spec/DD/20100524/DI";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
const TF: &str = "https://tentaflow.app/bpmn/1";
const GRAPH_ELEMENTS: [(&str, &str); 25] = [
    (BPMN, "extensionElements"),
    (BPMN, "startEvent"),
    (BPMN, "intermediateCatchEvent"),
    (BPMN, "intermediateThrowEvent"),
    (BPMN, "boundaryEvent"),
    (BPMN, "endEvent"),
    (BPMN, "userTask"),
    (BPMN, "serviceTask"),
    (BPMN, "scriptTask"),
    (BPMN, "manualTask"),
    (BPMN, "sendTask"),
    (BPMN, "receiveTask"),
    (BPMN, "subProcess"),
    (BPMN, "callActivity"),
    (BPMN, "exclusiveGateway"),
    (BPMN, "eventBasedGateway"),
    (BPMN, "parallelGateway"),
    (BPMN, "inclusiveGateway"),
    (BPMN, "sequenceFlow"),
    (BPMN, "laneSet"),
    (BPMN, "dataObject"),
    (BPMN, "dataObjectReference"),
    (BPMN, "dataStoreReference"),
    (BPMN, "association"),
    (BPMN, "textAnnotation"),
];

#[derive(Debug)]
struct Element {
    ns: String,
    local: String,
    attrs: HashMap<(String, String), String>,
    qnames: HashMap<String, (String, String)>,
    children: Vec<Element>,
    text: String,
    offset: usize,
}

#[derive(Debug)]
struct XmlElementError {
    message: String,
    element_id: Option<String>,
    offset: usize,
}

impl std::fmt::Display for XmlElementError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for XmlElementError {}

impl Element {
    fn find_id(&self, id: &str) -> Option<&Element> {
        if self.attr("id") == Some(id) {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find_id(id))
    }
    fn is(&self, ns: &str, local: &str) -> bool {
        self.ns == ns && self.local == local
    }
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .get(&(String::new(), name.to_string()))
            .map(String::as_str)
    }
    fn required(&self, name: &str) -> Result<String> {
        self.attr(name).map(str::to_string).with_context(|| {
            format!(
                "{} at byte {} requires attribute {name}",
                self.local, self.offset
            )
        })
    }
    fn reference(&self, name: &str, namespace: &str) -> Result<String> {
        let (uri, local) = self.qnames.get(name).ok_or_else(|| XmlElementError {
            message: format!(
                "{} at byte {} requires QName {name}",
                self.local, self.offset
            ),
            element_id: self.attr("id").map(str::to_string),
            offset: self.offset,
        })?;
        if (name == "signalRef" && uri != namespace) || (!uri.is_empty() && uri != namespace) {
            return Err(XmlElementError {
                message: format!("foreign QName {name} at byte {}", self.offset),
                element_id: self.attr("id").map(str::to_string),
                offset: self.offset,
            }
            .into());
        }
        Ok(local.clone())
    }
    fn attrs_only(&self, allowed: &[&str]) -> Result<()> {
        for (ns, name) in self.attrs.keys() {
            ensure!(
                (ns.is_empty() && allowed.contains(&name.as_str()))
                    || (matches!(
                        self.local.as_str(),
                        "conditionExpression" | "loopCardinality" | "loopCondition" | "from"
                    ) && self.ns == BPMN
                        && ns == XSI
                        && name == "type"),
                "unsupported {} attribute {{{}}}{} at byte {}",
                self.local,
                ns,
                name,
                self.offset
            );
        }
        Ok(())
    }
    fn children_only(&self, allowed: &[(&str, &str)]) -> Result<()> {
        for child in &self.children {
            ensure!(
                allowed.iter().any(|(ns, local)| child.is(ns, local)),
                "unsupported element {{{}}}{} at byte {}",
                child.ns,
                child.local,
                child.offset
            );
        }
        Ok(())
    }
    fn child(&self, ns: &str, local: &str) -> Result<Option<&Element>> {
        let mut matches = self.children.iter().filter(|child| child.is(ns, local));
        let first = matches.next();
        if let Some(duplicate) = matches.next() {
            return Err(XmlElementError {
                message: format!(
                    "duplicate element {{{ns}}}{local} at byte {} inside {}",
                    duplicate.offset, self.local
                ),
                element_id: self.attr("id").map(str::to_string),
                offset: duplicate.offset,
            }
            .into());
        }
        Ok(first)
    }
}

fn ns_text(result: ResolveResult<'_>) -> Result<String> {
    match result {
        ResolveResult::Bound(namespace) => Ok(String::from_utf8(namespace.0.to_vec())?),
        ResolveResult::Unbound => Ok(String::new()),
        ResolveResult::Unknown(prefix) => bail!(
            "undeclared XML namespace prefix {}",
            String::from_utf8_lossy(&prefix)
        ),
    }
}

/// Deepest element nesting the readers accept. Real BPMN stays far below it
/// (definitions > process > three subprocess levels > task > extension >
/// parameter); the cap keeps a hostile document from building a tree whose
/// recursive drop or walk could exhaust a worker thread's stack, and it is
/// checked as an element opens, before the deep tree exists. The tolerant
/// reader walks the tree more times and with larger frames, so its cap is
/// lower: with ids on every level a debug build on a 2 MiB test thread
/// overflowed at 58 nested subprocesses there.
const MAX_STRICT_DEPTH: usize = 64;
const MAX_TOLERANT_DEPTH: usize = 32;

fn parse_tree(xml: &str) -> Result<Element> {
    parse_tree_with(xml, false)
}

/// `tolerant` is the foreign-document reader: an `xsi:type` outside
/// `bpmn:tFormalExpression` is kept (as `{namespace}local`) for the caller to
/// judge instead of aborting the read, and nesting is bounded.
fn parse_tree_with(xml: &str, tolerant: bool) -> Result<Element> {
    ensure!(xml.len() <= MAX_MODEL_BYTES, "BPMN XML exceeds 512 KiB");
    let max_depth = if tolerant { MAX_TOLERANT_DEPTH } else { MAX_STRICT_DEPTH };
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<Element> = Vec::new();
    let mut root = None;
    let mut xml_ids = HashMap::new();
    let mut buffer = Vec::new();
    loop {
        let offset = reader.buffer_position() as usize;
        let (namespace, event) = match reader.read_resolved_event_into(&mut buffer) {
            Ok(read) => read,
            // A foreign document gets the position of its syntax error.
            Err(error) if tolerant => {
                return Err(XmlElementError {
                    message: error.to_string(),
                    element_id: None,
                    offset: usize::try_from(reader.error_position()).unwrap_or_default(),
                }
                .into())
            }
            Err(error) => return Err(error.into()),
        };
        let is_empty = matches!(&event, Event::Empty(_));
        match event {
            Event::Start(start) | Event::Empty(start) => {
                let ns = ns_text(namespace)?;
                let local = String::from_utf8(start.local_name().as_ref().to_vec())?;
                let mut attrs = HashMap::new();
                let mut qnames = HashMap::new();
                for attr in start.attributes().with_checks(true) {
                    let attr = match attr {
                        Ok(attr) => attr,
                        // Malformed attributes are reported at their tag.
                        Err(error) if tolerant => {
                            return Err(XmlElementError {
                                message: error.to_string(),
                                element_id: None,
                                offset,
                            }
                            .into())
                        }
                        Err(error) => return Err(error.into()),
                    };
                    let raw = attr.key.as_ref();
                    if raw == b"xmlns" || raw.starts_with(b"xmlns:") {
                        continue;
                    }
                    let (attr_ns, attr_local) = reader.resolver().resolve_attribute(attr.key);
                    let attr_ns = ns_text(attr_ns)?;
                    let attr_local = String::from_utf8(attr_local.as_ref().to_vec())?;
                    let value = attr.normalized_value(XmlVersion::Implicit1_0)?.into_owned();
                    if attr_ns.is_empty()
                        && matches!(
                            attr_local.as_str(),
                            "messageRef"
                                | "errorRef"
                                | "escalationRef"
                                | "signalRef"
                                | "calledElement"
                                | "processRef"
                                | "dataStoreRef"
                        )
                    {
                        let invalid_qname = |reason: &str| XmlElementError {
                            message: format!("{reason} at byte {offset}"),
                            element_id: stack
                                .last()
                                .and_then(|parent| parent.attr("id"))
                                .map(str::to_string),
                            offset,
                        };
                        let (uri, local) = if let Some((prefix, local)) = value.split_once(':') {
                            if prefix.is_empty() || local.is_empty() || local.contains(':') {
                                return Err(invalid_qname("malformed QName").into());
                            }
                            let (resolved, _) =
                                reader.resolver().resolve_element(QName(value.as_bytes()));
                            (
                                ns_text(resolved)
                                    .map_err(|_| invalid_qname("undeclared QName namespace"))?,
                                local.to_string(),
                            )
                        } else {
                            (String::new(), value.clone())
                        };
                        if local.is_empty()
                            || !local
                                .bytes()
                                .next()
                                .is_some_and(|first| first.is_ascii_alphabetic())
                            || !local.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                            })
                        {
                            return Err(invalid_qname("invalid QName").into());
                        }
                        qnames.insert(attr_local.clone(), (uri, local));
                    }
                    let mut value = value;
                    if attr_ns == XSI && attr_local == "type" {
                        let (type_ns, type_local) =
                            reader.resolver().resolve_element(QName(value.as_bytes()));
                        if tolerant {
                            value = format!(
                                "{{{}}}{}",
                                ns_text(type_ns)?,
                                String::from_utf8_lossy(type_local.as_ref())
                            );
                        } else {
                            ensure!(
                                ns_text(type_ns)? == BPMN
                                    && type_local.as_ref() == b"tFormalExpression",
                                "unsupported condition expression type at byte {offset}"
                            );
                        }
                    }
                    ensure!(
                        attrs.insert((attr_ns, attr_local), value).is_none(),
                        "duplicate XML attribute at byte {offset}"
                    );
                }
                if [BPMN, BPMNDI, DC, DI].contains(&ns.as_str()) {
                    if let Some(id) = attrs.get(&(String::new(), "id".to_string())) {
                        if let Some(first_offset) = xml_ids.insert(id.clone(), offset) {
                            return Err(XmlElementError {
                                message: format!("duplicate XML ID {id} at byte {offset}; first at byte {first_offset}"),
                                element_id: Some(id.clone()),
                                offset,
                            }
                            .into());
                        }
                    }
                }
                let element = Element {
                    ns,
                    local,
                    attrs,
                    qnames,
                    children: Vec::new(),
                    text: String::new(),
                    offset,
                };
                ensure!(
                    stack.len() < max_depth,
                    "XML nesting deeper than {max_depth} levels at byte {offset}"
                );
                if is_empty {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(element);
                    } else {
                        ensure!(root.is_none(), "multiple XML roots");
                        root = Some(element);
                    }
                } else {
                    stack.push(element);
                }
            }
            Event::End(_) => {
                if stack.last().is_some_and(|element| {
                    element.is(BPMN, "loopDataInputRef")
                        || (element.is(BPMN, "source") || element.is(BPMN, "target"))
                            && stack.iter().rev().nth(1)
                                .is_some_and(|parent| parent.is(BPMN, "linkEventDefinition"))
                })
                {
                    let reference = stack.last().expect("open loopDataInputRef");
                    let value = reference.text.trim();
                    let reference_offset = reference.offset;
                    let activity_id = stack
                        .iter()
                        .rev()
                        .find_map(|element| element.attr("id"))
                        .map(str::to_string);
                    let (resolved, local) =
                        reader.resolver().resolve_element(QName(value.as_bytes()));
                    let uri = ns_text(resolved).map_err(|error| XmlElementError {
                        message: format!(
                            "invalid QName text at byte {reference_offset}: {error}"
                        ),
                        element_id: activity_id.clone(),
                        offset: reference_offset,
                    })?;
                    let local = String::from_utf8(local.as_ref().to_vec())?;
                    if value.is_empty()
                        || !local
                            .bytes()
                            .next()
                            .is_some_and(|byte| byte.is_ascii_alphabetic())
                        || !local.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                        })
                    {
                        return Err(XmlElementError {
                            message: format!(
                                "invalid QName text at byte {reference_offset}"
                            ),
                            element_id: activity_id,
                            offset: reference_offset,
                        }
                        .into());
                    }
                    stack
                        .last_mut()
                        .expect("open loopDataInputRef")
                        .qnames
                        .insert("text".into(), (uri, local));
                }
                let element = stack.pop().context("unexpected XML closing tag")?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(element);
                } else {
                    ensure!(root.is_none(), "multiple XML roots");
                    root = Some(element);
                }
            }
            Event::Text(text) => {
                let decoded = text.xml_content(XmlVersion::Implicit1_0)?;
                let value = quick_xml::escape::unescape(&decoded)?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&value);
                } else {
                    ensure!(value.trim().is_empty(), "text outside BPMN root");
                }
            }
            Event::CData(text) => {
                let value = text.decode()?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&value);
                } else {
                    ensure!(value.trim().is_empty(), "text outside BPMN root");
                }
            }
            Event::GeneralRef(reference) => {
                let value = if let Some(character) = reference.resolve_char_ref()? {
                    character.to_string()
                } else {
                    let name = reference.decode()?;
                    quick_xml::escape::resolve_predefined_entity(&name)
                        .context("custom XML entities are unsupported")?
                        .to_string()
                };
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&value);
                } else {
                    ensure!(
                        value.trim().is_empty(),
                        "character reference outside BPMN root"
                    );
                }
            }
            Event::Decl(_) | Event::Comment(_) => {}
            Event::Eof => break,
            Event::DocType(_) | Event::PI(_) => {
                bail!("unsupported XML directive or entity at byte {offset}")
            }
        }
        buffer.clear();
    }
    ensure!(stack.is_empty(), "unclosed XML element");
    root.context("BPMN XML is empty")
}

fn mapping(parent: &Element, name: &str) -> Result<BTreeMap<String, String>> {
    match parent.child(TF, name)? {
        Some(element) => {
            element.attrs_only(&[])?;
            ensure!(
                element.children.is_empty(),
                "mapping element may only contain JSON text"
            );
            serde_json::from_str(element.text.trim())
                .with_context(|| format!("invalid {name} JSON at byte {}", element.offset))
        }
        None => Ok(BTreeMap::new()),
    }
}

/// The text of `<tentaflow:agentConfig>`: what an agent step carries besides
/// its agent id and iteration budget attributes.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentConfigXml {
    goal_expression: String,
    allowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_schema: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageStartConfig {
    output_mapping: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageCatchConfig {
    correlation_expression: String,
    output_mapping: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageThrowConfig {
    target: ProcessMessageTargetSpec,
    correlation_expression: String,
    payload_expression: String,
    ttl_seconds: u32,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SignalThrowConfig {
    payload_expression: String,
    ttl_seconds: u32,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SignalCatchConfig {
    output_mapping: BTreeMap<String, String>,
}

fn message_configuration<T: serde::de::DeserializeOwned>(
    element: &Element,
    marker: &str,
) -> Result<T> {
    let extension = element
        .child(BPMN, "extensionElements")?
        .ok_or_else(|| XmlElementError {
            message: format!(
                "{} requires TentaFlow {marker} marker at byte {}",
                element.local, element.offset
            ),
            element_id: element.attr("id").map(str::to_string),
            offset: element.offset,
        })?;
    extension.attrs_only(&[]).map_err(|error| XmlElementError {
        message: format!(
            "invalid message extension at byte {}: {error}",
            extension.offset
        ),
        element_id: element.attr("id").map(str::to_string),
        offset: extension.offset,
    })?;
    let allows_repeat = matches!(element.local.as_str(), "sendTask" | "receiveTask");
    if extension
        .children
        .first()
        .is_none_or(|child| !child.is(TF, marker))
        || extension.children.len()
            != 1 + usize::from(
                allows_repeat
                    && extension
                        .children
                        .get(1)
                        .is_some_and(|child| child.is(TF, "repeat")),
            )
    {
        let offending = extension
            .children
            .iter()
            .enumerate()
            .find(|(index, child)| {
                !((index == &0 && child.is(TF, marker))
                    || (allows_repeat && index == &1 && child.is(TF, "repeat")))
            })
            .map(|(_, child)| child)
            .unwrap_or(extension);
        return Err(XmlElementError {
            message: format!(
                "{} requires exactly one TentaFlow {marker} marker at byte {}",
                element.local, offending.offset
            ),
            element_id: element.attr("id").map(str::to_string),
            offset: offending.offset,
        }
        .into());
    }
    let config = &extension.children[0];
    config.attrs_only(&[]).map_err(|error| XmlElementError {
        message: format!("invalid {marker} marker at byte {}: {error}", config.offset),
        element_id: element.attr("id").map(str::to_string),
        offset: config.offset,
    })?;
    if !config.children.is_empty() {
        return Err(XmlElementError {
            message: format!(
                "{marker} config must contain JSON text at byte {}",
                config.offset
            ),
            element_id: element.attr("id").map(str::to_string),
            offset: config.offset,
        }
        .into());
    }
    serde_json::from_str(config.text.trim()).map_err(|error| {
        XmlElementError {
            message: format!("invalid {marker} config at byte {}: {error}", config.offset),
            element_id: element.attr("id").map(str::to_string),
            offset: config.offset,
        }
        .into()
    })
}

fn event_reference(element: &Element, kind: &str, namespace: &str) -> Result<String> {
    let definition = element
        .child(BPMN, kind)?
        .context("event definition is required")?;
    let attribute = match kind {
        "messageEventDefinition" => "messageRef",
        "escalationEventDefinition" => "escalationRef",
        "signalEventDefinition" => "signalRef",
        _ => "errorRef",
    };
    definition.attrs_only(&[attribute])?;
    ensure!(
        definition.children.is_empty() && definition.text.trim().is_empty(),
        "event definition cannot contain other content at byte {}",
        definition.offset
    );
    definition.reference(attribute, namespace)
}

fn link_definition_from_xml(
    element: &Element,
    target_namespace: &str,
) -> Result<ProcessLinkEventDefinition> {
    let definition = element.child(BPMN, "linkEventDefinition")?
        .context("Link event requires one linkEventDefinition")?;
    definition.attrs_only(&["id", "name"])?;
    definition.children_only(&[(BPMN, "source"), (BPMN, "target")])?;
    let mut source_refs = Vec::new();
    let mut target_ref = None;
    for child in &definition.children {
        child.attrs_only(&[])?;
        ensure!(child.children.is_empty(),
            "Link reference cannot contain elements at byte {}", child.offset);
        let (uri, id) = child.qnames.get("text")
            .with_context(|| format!("Link reference lacks QName at byte {}", child.offset))?;
        ensure!(uri.is_empty() || uri == target_namespace,
            "foreign Link reference QName at byte {}", child.offset);
        if child.is(BPMN, "source") {
            ensure!(target_ref.is_none(),
                "Link source must precede target at byte {}", child.offset);
            source_refs.push(id.clone());
        } else {
            ensure!(target_ref.replace(id.clone()).is_none(),
                "Link definition has multiple targets at byte {}", child.offset);
        }
    }
    Ok(ProcessLinkEventDefinition {
        id: definition.required("id")?,
        name: definition.required("name")?,
        source_refs,
        target_ref,
    })
}

fn xml_boolean(value: Option<&str>, default: bool, element: &Element, name: &str) -> Result<bool> {
    match value {
        None => Ok(default),
        Some("true" | "1") => Ok(true),
        Some("false" | "0") => Ok(false),
        Some(_) => bail!("invalid {name} at byte {}", element.offset),
    }
}

fn repeat_expression(element: &Element) -> Result<String> {
    element.attrs_only(&["language"])?;
    ensure!(
        element
            .attrs
            .contains_key(&(XSI.to_string(), "type".to_string()))
            && element.attr("language") == Some("https://cel.dev/spec")
            && element.children.is_empty(),
        "unsupported {} expression at byte {}",
        element.local,
        element.offset
    );
    Ok(element.text.clone())
}

fn activity_io_from_xml(element: &Element) -> Result<Option<ProcessActivityIo>> {
    let Some(io) = element.child(BPMN, "ioSpecification")? else {
        ensure!(
            !element
                .children
                .iter()
                .any(|child| child.is(BPMN, "dataInputAssociation")
                    || child.is(BPMN, "dataOutputAssociation")),
            "activity associations require ioSpecification at byte {}",
            element.offset
        );
        return Ok(None);
    };
    let collection_id = element.child(BPMN, "multiInstanceLoopCharacteristics")?
        .and_then(|mi| mi.children.iter().find(|child| child.is(BPMN, "loopDataInputRef")))
        .and_then(|reference| reference.qnames.get("text"))
        .map(|(_, id)| id.as_str());
    if collection_id.is_some()
        && io.child(BPMN, "inputSet")?.is_some_and(|set| set.attr("id").is_none()) {
        return Ok(None);
    }
    io.attrs_only(&[])?;
    ensure!(io.text.trim().is_empty(),
        "activity ioSpecification has unsupported text at byte {}", io.offset);
    io.children_only(&[
        (BPMN, "extensionElements"),
        (BPMN, "dataInput"),
        (BPMN, "dataOutput"),
        (BPMN, "inputSet"),
        (BPMN, "outputSet"),
    ])?;
    let mut data_inputs = Vec::new();
    let mut data_outputs = Vec::new();
    let mut input_set_id = None;
    let mut output_set_id = None;
    let mut input_set = Vec::new();
    let mut output_set = Vec::new();
    let mut rank = 0;
    for child in &io.children {
        let next = match child.local.as_str() {
            "extensionElements" => 0,
            "dataInput" => 1,
            "dataOutput" => 2,
            "inputSet" => 3,
            "outputSet" => 4,
            _ => unreachable!("validated IO child"),
        };
        ensure!(
            next >= rank && (next < 3 || next > rank),
            "activity IO children are out of order at byte {}",
            child.offset
        );
        rank = next;
        match child.local.as_str() {
            "extensionElements" => {
                ensure!(child.offset == io.children[0].offset,
                    "activity IO extension must precede data items at byte {}", child.offset);
            }
            "dataInput" => {
                child.attrs_only(&["id", "name", "isCollection"])?;
                ensure!(
                    child.children.is_empty() && child.text.trim().is_empty(),
                    "dataInput must be empty"
                );
                if collection_id.is_some_and(|id| child.attr("id") == Some(id)) {
                    ensure!(child.attr("isCollection") == Some("true")
                        && child.attr("name").is_none(),
                        "collection input differs from loopDataInputRef");
                    continue;
                }
                ensure!(child.attr("isCollection").is_none(),
                    "activity data input cannot be a collection");
                data_inputs.push(ProcessIoDataInput {
                    id: child.required("id")?,
                    name: child.attr("name").map(str::to_string),
                });
            }
            "dataOutput" => {
                child.attrs_only(&["id", "name"])?;
                ensure!(child.text.trim().is_empty(),
                    "dataOutput has unsupported text at byte {}", child.offset);
                child.children_only(&[(BPMN, "extensionElements")])?;
                let extension = child
                    .child(BPMN, "extensionElements")?
                    .context("dataOutput requires valueExpression")?;
                extension.attrs_only(&[])?;
                ensure!(extension.text.trim().is_empty(),
                    "dataOutput extension has unsupported text at byte {}", extension.offset);
                extension.children_only(&[(TF, "valueExpression")])?;
                ensure!(
                    extension.children.len() == 1,
                    "dataOutput requires one valueExpression"
                );
                let expression = extension
                    .child(TF, "valueExpression")?
                    .expect("validated valueExpression");
                expression.attrs_only(&["language"])?;
                ensure!(
                    expression.attr("language") == Some("https://cel.dev/spec")
                        && expression.children.is_empty(),
                    "unsupported dataOutput expression"
                );
                data_outputs.push(ProcessIoDataOutput {
                    id: child.required("id")?,
                    name: child.attr("name").map(str::to_string),
                    value_expression: expression.text.clone(),
                });
            }
            "inputSet" | "outputSet" => {
                child.attrs_only(&["id"])?;
                ensure!(child.text.trim().is_empty(),
                    "activity IO set has unsupported text at byte {}", child.offset);
                let input = child.local == "inputSet";
                child.children_only(&[(
                    BPMN,
                    if input {
                        "dataInputRefs"
                    } else {
                        "dataOutputRefs"
                    },
                )])?;
                let mut refs = child
                    .children
                    .iter()
                    .map(|reference| {
                        reference.attrs_only(&[])?;
                        ensure!(
                            reference.children.is_empty(),
                            "IO set reference must be text"
                        );
                        Ok(reference.text.trim().to_string())
                    })
                    .collect::<Result<Vec<_>>>()?;
                if input {
                    if let Some(collection_id) = collection_id {
                        ensure!(refs.first().is_some_and(|reference| reference == collection_id),
                            "collection input must lead activity inputSet");
                        refs.remove(0);
                    }
                    input_set_id = Some(child.required("id")?);
                    input_set = refs;
                } else {
                    output_set_id = Some(child.required("id")?);
                    output_set = refs;
                }
            }
            _ => unreachable!("validated IO child"),
        }
    }
    let input_set_id = input_set_id.context("activity IO requires inputSet")?;
    let output_set_id = output_set_id.context("activity IO requires outputSet")?;
    let coordinator_output = io.child(BPMN, "extensionElements")?
        .map(coordinator_output_from_xml).transpose()?;
    let mut input_associations = Vec::new();
    let mut output_associations = Vec::new();
    let mut outputs_started = false;
    for child in &element.children {
        if child.is(BPMN, "dataInputAssociation") {
            if collection_id.is_some_and(|collection_id| child.children.iter()
                .find(|part| part.is(BPMN, "targetRef"))
                .is_some_and(|target| target.text.trim() == collection_id)) {
                continue;
            }
            ensure!(
                !outputs_started,
                "input association follows output association"
            );
            child.attrs_only(&["id"])?;
            ensure!(child.text.trim().is_empty(),
                "input association has unsupported text at byte {}", child.offset);
            child.children_only(&[
                (BPMN, "sourceRef"),
                (BPMN, "targetRef"),
                (BPMN, "assignment"),
            ])?;
            let id = child.required("id")?;
            let target = child
                .child(BPMN, "targetRef")?
                .context("input association requires targetRef")?;
            target.attrs_only(&[])?;
            ensure!(target.children.is_empty(), "targetRef must be text");
            if let Some(source) = child.child(BPMN, "sourceRef")? {
                ensure!(
                    child.children.len() == 2,
                    "direct input association requires source and target"
                );
                source.attrs_only(&[])?;
                ensure!(source.children.is_empty(), "sourceRef must be text");
                input_associations.push(ProcessInputAssociation::DirectRef {
                    id,
                    source_object_ref_id: source.text.trim().to_string(),
                    target_input_id: target.text.trim().to_string(),
                });
            } else {
                let assignment = child
                    .child(BPMN, "assignment")?
                    .context("input assignment requires CEL expression")?;
                assignment.attrs_only(&[])?;
                ensure!(assignment.text.trim().is_empty(),
                    "input assignment has unsupported text at byte {}", assignment.offset);
                assignment.children_only(&[(BPMN, "from"), (BPMN, "to")])?;
                let from = assignment
                    .child(BPMN, "from")?
                    .context("input assignment requires from")?;
                let to = assignment
                    .child(BPMN, "to")?
                    .context("input assignment requires to")?;
                to.attrs_only(&[])?;
                ensure!(
                    assignment.children.len() == 2
                        && from.offset < to.offset
                        && to.text.trim() == target.text.trim()
                        && to.children.is_empty(),
                    "input assignment target must match targetRef"
                );
                input_associations.push(ProcessInputAssociation::CelAssignment {
                    id,
                    from_expression: repeat_expression(from)?,
                    target_input_id: target.text.trim().to_string(),
                });
            }
        } else if child.is(BPMN, "dataOutputAssociation") {
            outputs_started = true;
            child.attrs_only(&["id"])?;
            ensure!(child.text.trim().is_empty(),
                "output association has unsupported text at byte {}", child.offset);
            child.children_only(&[(BPMN, "sourceRef"), (BPMN, "targetRef")])?;
            ensure!(
                child.children.len() == 2,
                "output association requires source and target"
            );
            let source = child
                .child(BPMN, "sourceRef")?
                .context("output association requires sourceRef")?;
            let target = child
                .child(BPMN, "targetRef")?
                .context("output association requires targetRef")?;
            source.attrs_only(&[])?;
            target.attrs_only(&[])?;
            ensure!(
                source.children.is_empty() && target.children.is_empty(),
                "output association references must be text"
            );
            output_associations.push(ProcessOutputAssociation {
                id: child.required("id")?,
                source_output_id: source.text.trim().to_string(),
                target_object_ref_id: target.text.trim().to_string(),
            });
        }
    }
    Ok(Some(ProcessActivityIo {
        data_inputs,
        data_outputs,
        input_set_id,
        input_set,
        output_set_id,
        output_set,
        input_associations,
        output_associations,
        coordinator_output,
    }))
}

fn coordinator_output_from_xml(extension: &Element) -> Result<ProcessCoordinatorOutputIo> {
    extension.attrs_only(&[])?;
    extension.children_only(&[(TF, "coordinatorOutput")])?;
    ensure!(extension.children.len() == 1 && extension.text.trim().is_empty(),
        "activity IO extension requires exactly one coordinator output");
    let coordinator = extension.child(TF, "coordinatorOutput")?
        .context("coordinator output is missing")?;
    coordinator.attrs_only(&["outputSetId"])?;
    coordinator.children_only(&[(TF, "dataOutput"), (TF, "outputSet"), (TF, "outputAssociation")])?;
    ensure!(coordinator.text.trim().is_empty(), "coordinator output has unsupported text");
    let mut data_outputs = Vec::new();
    let mut output_set = None;
    let mut output_associations = Vec::new();
    let mut rank = 0;
    for child in &coordinator.children {
        let next = match child.local.as_str() {
            "dataOutput" => 1,
            "outputSet" => 2,
            "outputAssociation" => 3,
            _ => unreachable!("validated coordinator output child"),
        };
        ensure!(next >= rank && (next != 2 || rank < 2),
            "coordinator output children are out of order at byte {}", child.offset);
        rank = next;
        match child.local.as_str() {
            "dataOutput" => {
                child.attrs_only(&["id", "name"])?;
                child.children_only(&[(TF, "valueExpression")])?;
                ensure!(child.children.len() == 1 && child.text.trim().is_empty(),
                    "coordinator data output requires one value expression");
                let expression = child.child(TF, "valueExpression")?
                    .context("coordinator data output requires value expression")?;
                expression.attrs_only(&["language"])?;
                ensure!(expression.attr("language") == Some("https://cel.dev/spec")
                    && expression.children.is_empty(),
                    "unsupported coordinator value expression");
                data_outputs.push(ProcessIoDataOutput {
                    id: child.required("id")?,
                    name: child.attr("name").map(str::to_string),
                    value_expression: expression.text.clone(),
                });
            }
            "outputSet" => {
                child.attrs_only(&[])?;
                ensure!(child.text.trim().is_empty(),
                    "coordinator output set has unsupported text at byte {}", child.offset);
                child.children_only(&[(TF, "dataOutputRef")])?;
                output_set = Some(child.children.iter().map(|reference| {
                    reference.attrs_only(&[])?;
                    ensure!(reference.children.is_empty(),
                        "coordinator output reference must be text");
                    Ok(reference.text.trim().to_string())
                }).collect::<Result<Vec<_>>>()?);
            }
            "outputAssociation" => {
                child.attrs_only(&["id", "sourceOutputId", "targetObjectRefId"])?;
                ensure!(child.children.is_empty() && child.text.trim().is_empty(),
                    "coordinator output association must be empty");
                output_associations.push(ProcessOutputAssociation {
                    id: child.required("id")?,
                    source_output_id: child.required("sourceOutputId")?,
                    target_object_ref_id: child.required("targetObjectRefId")?,
                });
            }
            _ => unreachable!("validated coordinator output child"),
        }
    }
    Ok(ProcessCoordinatorOutputIo {
        data_outputs,
        output_set_id: coordinator.required("outputSetId")?,
        output_set: output_set.context("coordinator output requires outputSet")?,
        output_associations,
    })
}

fn repeat_from_xml(element: &Element, target_namespace: &str) -> Result<Option<ProcessRepeatSpec>> {
    let mi = element.child(BPMN, "multiInstanceLoopCharacteristics")?;
    let standard = element.child(BPMN, "standardLoopCharacteristics")?;
    let activity_io_present = if let Some(io) = element.child(BPMN, "ioSpecification")? {
        io.child(BPMN, "inputSet")?
            .is_some_and(|set| set.attr("id").is_some())
    } else {
        false
    };
    if let (Some(mi), Some(standard)) = (mi, standard) {
        let offending = if mi.offset > standard.offset {
            mi
        } else {
            standard
        };
        return Err(XmlElementError {
            message: format!("mixed repeat characteristics at byte {}", offending.offset),
            element_id: element.attr("id").map(str::to_string),
            offset: offending.offset,
        }
        .into());
    }
    let extension = element.child(BPMN, "extensionElements")?;
    let binding = extension
        .map(|ext| ext.child(TF, "repeat"))
        .transpose()?
        .flatten();
    if mi.is_none() && standard.is_none() {
        ensure!(
            binding.is_none(),
            "repeat extension lacks loop characteristics at byte {}",
            element.offset
        );
        return Ok(None);
    }
    ensure!(
        element.text.trim().is_empty(),
        "activity repeat has unsupported text at byte {}",
        element.offset
    );
    let binding = binding.context("loop characteristics require TentaFlow repeat binding")?;
    binding.attrs_only(&["outputCollectionVariable"])?;
    ensure!(
        binding.children.is_empty() && binding.text.trim().is_empty(),
        "repeat binding must be empty at byte {}",
        binding.offset
    );
    let output_collection_variable = binding.required("outputCollectionVariable")?;
    let mut previous_rank = 0;
    let mut after_activity = false;
    for child in &element.children {
        let rank = match child.local.as_str() {
            "documentation" if child.ns == BPMN => 0,
            "extensionElements" if child.ns == BPMN => 1,
            "ioSpecification" if child.ns == BPMN => 2,
            "dataInputAssociation" if child.ns == BPMN => 3,
            "dataOutputAssociation" if child.ns == BPMN => 4,
            "multiInstanceLoopCharacteristics" | "standardLoopCharacteristics"
                if child.ns == BPMN =>
            {
                5
            }
            _ => 6,
        };
        if rank == 0 {
            ensure!(
                previous_rank == 0,
                "documentation follows activity content at byte {}",
                child.offset
            );
            continue;
        }
        if rank == 6 {
            after_activity = true;
            continue;
        }
        ensure!(
            !after_activity && (rank > previous_rank || (rank == previous_rank && matches!(rank, 3 | 4))),
            "unsupported activity repeat child order at byte {}",
            child.offset
        );
        previous_rank = rank;
    }
    if let Some(mi) = mi {
        mi.attrs_only(&["isSequential", "behavior"])?;
        ensure!(
            mi.text.trim().is_empty(),
            "multi-instance characteristic has unsupported text at byte {}",
            mi.offset
        );
        ensure!(
            mi.attr("behavior").is_none_or(|value| value == "All"),
            "unsupported multi-instance behavior at byte {}",
            mi.offset
        );
        mi.children_only(&[
            (BPMN, "loopCardinality"),
            (BPMN, "loopDataInputRef"),
            (BPMN, "inputDataItem"),
        ])?;
        let mode = if xml_boolean(mi.attr("isSequential"), false, mi, "isSequential")? {
            ProcessMultiInstanceMode::Sequential
        } else {
            ProcessMultiInstanceMode::Parallel
        };
        let input = if let Some(cardinality) = mi.child(BPMN, "loopCardinality")? {
            ensure!(
                mi.children.len() == 1,
                "cardinality repeat has unsupported children at byte {}",
                mi.offset
            );
            let literal = repeat_expression(cardinality)?;
            ensure!(
                !literal.is_empty() && literal.bytes().all(|byte| byte.is_ascii_digit()),
                "repeat cardinality must be a bounded integer at byte {}",
                cardinality.offset
            );
            let count = literal.parse().map_err(|error| XmlElementError {
                message: format!(
                    "invalid repeat cardinality at byte {}: {error}",
                    cardinality.offset
                ),
                element_id: element.attr("id").map(str::to_string),
                offset: cardinality.offset,
            })?;
            if count > 16 {
                return Err(XmlElementError {
                    message: format!(
                        "repeat cardinality exceeds 16 at byte {}",
                        cardinality.offset
                    ),
                    element_id: element.attr("id").map(str::to_string),
                    offset: cardinality.offset,
                }
                .into());
            }
            ProcessMultiInstanceInput::Cardinality { count }
        } else {
            ensure!(
                mi.children.len() == 2,
                "collection repeat requires an input ref and item at byte {}",
                mi.offset
            );
            ensure!(
                mi.children[0].is(BPMN, "loopDataInputRef")
                    && mi.children[1].is(BPMN, "inputDataItem"),
                "collection repeat children are out of order at byte {}",
                mi.offset
            );
            let reference = mi
                .child(BPMN, "loopDataInputRef")?
                .context("collection repeat lacks loopDataInputRef")?;
            reference.attrs_only(&[])?;
            ensure!(
                reference.children.is_empty(),
                "loopDataInputRef must be QName text"
            );
            let (uri, data_id) = reference
                .qnames
                .get("text")
                .context("loopDataInputRef requires a QName")?;
            ensure!(
                uri == target_namespace,
                "foreign loopDataInputRef QName at byte {}",
                reference.offset
            );
            let item = mi
                .child(BPMN, "inputDataItem")?
                .context("collection repeat lacks inputDataItem")?;
            item.attrs_only(&["id", "isCollection"])?;
            ensure!(
                item.attr("id").is_some()
                    && !xml_boolean(item.attr("isCollection"), false, item, "isCollection")?,
                "invalid repeat inputDataItem at byte {}",
                item.offset
            );
            ensure!(
                item.children.is_empty() && item.text.trim().is_empty(),
                "repeat inputDataItem must be empty at byte {}",
                item.offset
            );
            let io = element
                .child(BPMN, "ioSpecification")?
                .context("collection repeat requires ioSpecification")?;
            io.attrs_only(&[])?;
            ensure!(
                io.text.trim().is_empty(),
                "repeat ioSpecification has unsupported text at byte {}",
                io.offset
            );
            io.children_only(&[
                (BPMN, "extensionElements"), (BPMN, "dataInput"),
                (BPMN, "dataOutput"), (BPMN, "inputSet"), (BPMN, "outputSet"),
            ])?;
            if !activity_io_present {
                ensure!(io.children.len() == 3
                    && io.children[0].is(BPMN, "dataInput")
                    && io.children[1].is(BPMN, "inputSet")
                    && io.children[2].is(BPMN, "outputSet"),
                    "collection repeat requires one input and two sets");
            }
            let matching_inputs = io.children.iter().filter(|child| child.is(BPMN, "dataInput")
                && child.attr("id") == Some(data_id.as_str())).collect::<Vec<_>>();
            ensure!(matching_inputs.len() == 1,
                "collection repeat requires one matching dataInput at byte {}", io.offset);
            let data = matching_inputs[0];
            data.attrs_only(&["id", "isCollection"])?;
            ensure!(
                data.attr("id") == Some(data_id.as_str())
                    && xml_boolean(data.attr("isCollection"), false, data, "isCollection")?
                    && data.children.is_empty()
                    && data.text.trim().is_empty(),
                "collection dataInput does not match QName at byte {}",
                data.offset
            );
            let set = io
                .child(BPMN, "inputSet")?
                .context("repeat inputSet is missing")?;
            set.attrs_only(&["id"])?;
            set.children_only(&[(BPMN, "dataInputRefs")])?;
            ensure!(
                set.text.trim().is_empty()
                    && set.children.first().is_some_and(|reference|
                        reference.text.trim() == data_id.as_str())
                    && (activity_io_present || set.children.len() == 1),
                "repeat inputSet does not select collection input at byte {}",
                set.offset
            );
            let output_set = io
                .child(BPMN, "outputSet")?
                .context("repeat outputSet is missing")?;
            output_set.attrs_only(&["id"])?;
            ensure!(
                output_set.text.trim().is_empty()
                    && (activity_io_present || output_set.children.is_empty()),
                "repeat outputSet must be empty at byte {}",
                output_set.offset
            );
            let matching_associations = element.children.iter()
                .filter(|child| child.is(BPMN, "dataInputAssociation")
                    && child.children.iter().any(|part| part.is(BPMN, "targetRef")
                        && part.text.trim() == data_id.as_str()))
                .collect::<Vec<_>>();
            ensure!(matching_associations.len() == 1,
                "repeat requires one collection input association at byte {}", element.offset);
            let association = matching_associations[0];
            if !activity_io_present {
                ensure!(element.children.iter().filter(|child|
                    child.is(BPMN, "dataInputAssociation")).count() == 1
                    && !element.children.iter().any(|child|
                        child.is(BPMN, "dataOutputAssociation")),
                    "collection repeat without activity IO has extra associations");
            }
            association.attrs_only(&["id"])?;
            ensure!(
                association.text.trim().is_empty(),
                "repeat association has unsupported text at byte {}",
                association.offset
            );
            association.children_only(&[(BPMN, "targetRef"), (BPMN, "assignment")])?;
            ensure!(
                association.children.len() == 2
                    && association.children[0].is(BPMN, "targetRef")
                    && association.children[1].is(BPMN, "assignment")
                    && association
                        .child(BPMN, "targetRef")?
                        .is_some_and(|target| target.children.is_empty()
                            && target.text.trim() == data_id.as_str()),
                "repeat association target differs from collection input at byte {}",
                association.offset
            );
            let assignment = association
                .child(BPMN, "assignment")?
                .context("repeat assignment is missing")?;
            assignment.attrs_only(&["id"])?;
            ensure!(
                assignment.text.trim().is_empty(),
                "repeat assignment has unsupported text at byte {}",
                assignment.offset
            );
            assignment.children_only(&[(BPMN, "from"), (BPMN, "to")])?;
            ensure!(
                assignment.children.len() == 2
                    && assignment.children[0].is(BPMN, "from")
                    && assignment.children[1].is(BPMN, "to")
                    && assignment.child(BPMN, "to")?.is_some_and(
                        |to| to.children.is_empty() && to.text.trim() == data_id.as_str()
                    ),
                "repeat assignment does not target collection input at byte {}",
                assignment.offset
            );
            let from = assignment
                .child(BPMN, "from")?
                .context("repeat collection expression is missing")?;
            ProcessMultiInstanceInput::CollectionExpression {
                expression: repeat_expression(from)?,
            }
        };
        ensure!(
            matches!(
                input,
                ProcessMultiInstanceInput::CollectionExpression { .. }
            ) || (element.child(BPMN, "ioSpecification")?.is_none()
                && !element.children.iter().any(|child|
                    child.is(BPMN, "dataInputAssociation")
                    || child.is(BPMN, "dataOutputAssociation")))
                || activity_io_present,
            "cardinality repeat cannot define collection IO at byte {}",
            element.offset
        );
        Ok(Some(ProcessRepeatSpec::MultiInstance {
            mode,
            input,
            output_collection_variable,
        }))
    } else {
        let standard = standard.context("structured loop characteristic is missing")?;
        standard.attrs_only(&["testBefore", "loopMaximum"])?;
        ensure!(
            standard.text.trim().is_empty(),
            "structured loop has unsupported text at byte {}",
            standard.offset
        );
        standard.children_only(&[(BPMN, "loopCondition")])?;
        ensure!(
            standard.children.len() == 1
                && (element.child(BPMN, "ioSpecification")?.is_none()
                    || activity_io_present),
            "structured loop has unsupported IO or child at byte {}",
            standard.offset
        );
        let condition = repeat_expression(
            standard
                .child(BPMN, "loopCondition")?
                .context("loop condition is missing")?,
        )?;
        let max_iterations =
            standard
                .required("loopMaximum")?
                .parse()
                .map_err(|error| XmlElementError {
                    message: format!("invalid loop maximum at byte {}: {error}", standard.offset),
                    element_id: element.attr("id").map(str::to_string),
                    offset: standard.offset,
                })?;
        if !(1..=32).contains(&max_iterations) {
            return Err(XmlElementError {
                message: format!("loop maximum outside 1..=32 at byte {}", standard.offset),
                element_id: element.attr("id").map(str::to_string),
                offset: standard.offset,
            }
            .into());
        }
        let test_before = xml_boolean(standard.attr("testBefore"), false, standard, "testBefore")?;
        Ok(Some(ProcessRepeatSpec::StructuredLoop {
            condition,
            test_before,
            max_iterations,
            output_collection_variable,
        }))
    }
}

/// A TentaFlow element that holds one value as JSON text. `owner_id` is the
/// element an importer points at when the text is not that value.
fn json_child<T: serde::de::DeserializeOwned>(
    parent: &Element,
    name: &str,
    owner_id: &str,
) -> Result<Option<T>> {
    let Some(element) = parent.child(TF, name)? else {
        return Ok(None);
    };
    element.attrs_only(&[])?;
    ensure!(
        element.children.is_empty(),
        "{name} must contain JSON text at byte {}",
        element.offset
    );
    serde_json::from_str(element.text.trim())
        .map(Some)
        .map_err(|error| {
            XmlElementError {
                message: format!("invalid {name} at byte {}: {error}", element.offset),
                element_id: Some(owner_id.to_string()),
                offset: element.offset,
            }
            .into()
        })
}

/// The form fields and the application form belong to the whole model, so only
/// the first process of a document may carry them.
fn process_fields(
    process: &Element,
    process_id: &str,
) -> Result<(Vec<ProcessFieldSpec>, Option<ProcessApplication>)> {
    let Some(extension) = process.child(BPMN, "extensionElements")? else {
        return Ok((Vec::new(), None));
    };
    Ok((
        json_child(extension, "fields", process_id)?.unwrap_or_default(),
        json_child(extension, "application", process_id)?,
    ))
}

fn process_configuration(
    process: &Element,
    process_id: &str,
) -> Result<(
    BTreeMap<String, serde_json::Value>,
    Option<String>,
    Option<ProcessWorkCalendar>,
    Option<ProcessCalendarPin>,
)> {
    let Some(extension) = process.child(BPMN, "extensionElements")? else {
        return Ok((BTreeMap::new(), None, None, None));
    };
    extension.attrs_only(&[])?;
    extension.children_only(&[
        (TF, "variables"),
        (TF, "timerTimezone"),
        (TF, "workCalendar"),
        (TF, "calendarPin"),
        (TF, "fields"),
        (TF, "application"),
    ])?;
    let timer_timezone = extension
        .child(TF, "timerTimezone")?
        .map(|element| {
            element.attrs_only(&[])?;
            ensure!(
                element.children.is_empty(),
                "timerTimezone must be text at byte {}",
                element.offset
            );
            ensure!(
                !element.text.is_empty(),
                "timerTimezone is empty at byte {}",
                element.offset
            );
            Ok(element.text.clone())
        })
        .transpose()?;
    let variables = extension
        .child(TF, "variables")?
        .context("process extension requires TentaFlow variables")?;
    variables.attrs_only(&[])?;
    ensure!(
        variables.children.is_empty(),
        "TentaFlow process variables cannot contain XML elements at byte {}",
        variables.offset
    );
    let invalid = |reason: String| XmlElementError {
        message: format!(
            "invalid TentaFlow process variables at byte {}: {reason}",
            variables.offset
        ),
        element_id: Some(process_id.to_string()),
        offset: variables.offset,
    };
    if variables.text.len() > MAX_VARIABLE_BYTES {
        return Err(invalid("JSON text exceeds 256 KiB".into()).into());
    }
    let value: serde_json::Value =
        serde_json::from_str(variables.text.trim()).map_err(|error| invalid(error.to_string()))?;
    validate_variables(&value).map_err(|error| invalid(error.to_string()))?;
    let variables = serde_json::from_value(value).map_err(|error| invalid(error.to_string()))?;
    let work_calendar = json_child(extension, "workCalendar", process_id)?;
    let calendar_pin = json_child(extension, "calendarPin", process_id)?;
    Ok((variables, timer_timezone, work_calendar, calendar_pin))
}

fn timer_spec(element: &Element, node_id: &str) -> Result<ProcessTimerSpec> {
    let timer = element
        .child(BPMN, "timerEventDefinition")?
        .context("timer event requires timerEventDefinition")?;
    timer.attrs_only(&[])?;
    timer.children_only(&[
        (BPMN, "timeDate"),
        (BPMN, "timeDuration"),
        (BPMN, "timeCycle"),
        (BPMN, "extensionElements"),
    ])?;
    ensure!(
        timer.children.len() == 1,
        "timer event {node_id} requires exactly one timer rule at byte {}",
        timer.offset
    );
    let rule = &timer.children[0];
    let invalid = |reason: String| XmlElementError {
        message: format!("invalid timer rule at byte {}: {reason}", rule.offset),
        element_id: Some(node_id.to_string()),
        offset: rule.offset,
    };
    if rule.is(BPMN, "extensionElements") {
        rule.attrs_only(&[])?;
        rule.children_only(&[(TF, "dailyTimer"), (TF, "workingDuration")])?;
        ensure!(
            rule.children.len() == 1,
            "timer extension requires one timer rule at byte {}",
            rule.offset
        );
        if let Some(working) = rule.child(TF, "workingDuration")? {
            working.attrs_only(&["seconds"])?;
            ensure!(
                working.children.is_empty() && working.text.trim().is_empty(),
                "workingDuration must have only attributes at byte {}",
                working.offset
            );
            return Ok(ProcessTimerSpec::WorkingDuration {
                seconds: working
                    .required("seconds")?
                    .parse()
                    .map_err(|error| invalid(format!("invalid working seconds: {error}")))?,
            });
        }
        let daily = rule
            .child(TF, "dailyTimer")?
            .context("dailyTimer is required")?;
        daily.attrs_only(&["hour", "minute", "totalFirings"])?;
        ensure!(
            daily.children.is_empty() && daily.text.trim().is_empty(),
            "dailyTimer must have only attributes at byte {}",
            daily.offset
        );
        return Ok(ProcessTimerSpec::Daily {
            hour: daily
                .required("hour")?
                .parse()
                .map_err(|error| invalid(format!("invalid hour: {error}")))?,
            minute: daily
                .required("minute")?
                .parse()
                .map_err(|error| invalid(format!("invalid minute: {error}")))?,
            total_firings: daily
                .attr("totalFirings")
                .map(|count| {
                    count
                        .parse()
                        .map_err(|error| invalid(format!("invalid count: {error}")))
                })
                .transpose()?,
        });
    }
    rule.attrs_only(&[])?;
    ensure!(
        rule.children.is_empty(),
        "timer rule must be text at byte {}",
        rule.offset
    );
    let value = rule.text.trim();
    if rule.is(BPMN, "timeDate") {
        return Ok(ProcessTimerSpec::Date {
            at: value.to_string(),
        });
    }
    let parse_seconds = |value: &str| -> Result<u32> {
        let profile = value
            .strip_prefix('P')
            .ok_or_else(|| invalid("duration must begin with P".into()))?;
        let (days, time) = if let Some((days, time)) = profile.split_once('T') {
            (days, Some(time))
        } else {
            (profile, None)
        };
        let mut seconds = 0_u64;
        let mut found = false;
        if !days.is_empty() {
            let day = days
                .strip_suffix('D')
                .ok_or_else(|| invalid("unsupported duration day component".into()))?;
            ensure!(
                !day.is_empty() && day.bytes().all(|byte| byte.is_ascii_digit()),
                "duration days must be an integer"
            );
            seconds = day
                .parse::<u64>()?
                .checked_mul(86_400)
                .context("duration exceeds supported range")?;
            found = true;
        }
        if let Some(mut rest) = time {
            ensure!(!rest.is_empty(), "duration T must have time components");
            for (suffix, multiplier) in [('H', 3600_u64), ('M', 60), ('S', 1)] {
                if let Some(index) = rest.find(suffix) {
                    let amount = &rest[..index];
                    ensure!(
                        !amount.is_empty() && amount.bytes().all(|byte| byte.is_ascii_digit()),
                        "duration components must be integers in D/H/M/S order"
                    );
                    seconds = seconds
                        .checked_add(
                            amount
                                .parse::<u64>()?
                                .checked_mul(multiplier)
                                .context("duration exceeds supported range")?,
                        )
                        .context("duration exceeds supported range")?;
                    rest = &rest[index + 1..];
                    found = true;
                }
            }
            ensure!(rest.is_empty(), "unsupported duration component");
        }
        ensure!(found, "duration must contain a D/H/M/S component");
        u32::try_from(seconds)
            .map_err(|error| invalid(format!("duration exceeds supported range: {error}")).into())
    };
    if rule.is(BPMN, "timeDuration") {
        return Ok(ProcessTimerSpec::Duration {
            seconds: parse_seconds(value)?,
        });
    }
    let (repetition, duration) = value
        .split_once('/')
        .ok_or_else(|| invalid("supported cycle profile is R[n]/PT{seconds}S".into()))?;
    ensure!(
        repetition.starts_with('R'),
        "timer cycle must start with R at byte {}",
        rule.offset
    );
    let count = &repetition[1..];
    let total_firings = if count.is_empty() {
        None
    } else {
        ensure!(
            count.bytes().all(|byte| byte.is_ascii_digit()),
            "timer cycle count must be an integer"
        );
        Some(
            count
                .parse()
                .map_err(|error| invalid(format!("invalid count: {error}")))?,
        )
    };
    let seconds = duration
        .strip_prefix("PT")
        .and_then(|value| value.strip_suffix('S'))
        .ok_or_else(|| invalid("supported cycle profile is R[n]/PT{seconds}S".into()))?;
    ensure!(
        !seconds.is_empty() && seconds.bytes().all(|byte| byte.is_ascii_digit()),
        "timer cycle requires integer seconds at byte {}",
        rule.offset
    );
    Ok(ProcessTimerSpec::Cycle {
        seconds: seconds
            .parse()
            .map_err(|error| invalid(format!("invalid cycle seconds: {error}")))?,
        total_firings,
    })
}

fn node_from_xml(element: &Element, target_namespace: &str) -> Result<ProcessNode> {
    let id = element.required("id")?;
    let name = element.attr("name").unwrap_or_default().to_string();
    let parsed_timer = || {
        timer_spec(element, &id).map_err(|error| {
            if error.downcast_ref::<XmlElementError>().is_some() {
                error
            } else {
                XmlElementError {
                    message: format!("invalid timer rule at byte {}: {error}", element.offset),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                }
                .into()
            }
        })
    };
    let kind = match element.local.as_str() {
        "startEvent" => {
            element.attrs_only(&["id", "name"])?;
            if let Some(definition) = element.child(BPMN, "signalEventDefinition")? {
                return Err(XmlElementError {
                    message: format!("signal start is unsupported at byte {}", definition.offset),
                    element_id: Some(id.clone()),
                    offset: definition.offset,
                }
                .into());
            }
            element.children_only(&[
                (BPMN, "timerEventDefinition"),
                (BPMN, "messageEventDefinition"),
                (BPMN, "extensionElements"),
            ])?;
            if element.children.is_empty() {
                ProcessNodeKind::Start
            } else if element.child(BPMN, "timerEventDefinition")?.is_some() {
                ensure!(
                    element.children.len() == 1,
                    "timer start cannot have another event definition"
                );
                ProcessNodeKind::TimerStart {
                    timer: parsed_timer()?,
                }
            } else {
                ensure!(
                    element.children.len() == 2,
                    "message start requires one definition and one config"
                );
                let config: MessageStartConfig = message_configuration(element, "message")?;
                ProcessNodeKind::MessageStart {
                    message_ref: event_reference(
                        element,
                        "messageEventDefinition",
                        target_namespace,
                    )?,
                    output_mapping: config.output_mapping,
                }
            }
        }
        "intermediateCatchEvent" => {
            element.attrs_only(&["id", "name"])?;
            element.children_only(&[
                (BPMN, "timerEventDefinition"),
                (BPMN, "messageEventDefinition"),
                (BPMN, "signalEventDefinition"),
                (BPMN, "linkEventDefinition"),
                (BPMN, "extensionElements"),
            ])?;
            if element.child(BPMN, "linkEventDefinition")?.is_some() {
                ensure!(element.children.len() == 1,
                    "Link Catch cannot have another event definition or extension");
                ProcessNodeKind::LinkCatch {
                    definition: link_definition_from_xml(element, target_namespace)?,
                }
            } else if element.child(BPMN, "timerEventDefinition")?.is_some() {
                ensure!(
                    element.children.len() == 1,
                    "timer catch cannot have another event definition"
                );
                ProcessNodeKind::TimerCatch {
                    timer: parsed_timer()?,
                }
            } else if let Some(definition) = element.child(BPMN, "signalEventDefinition")? {
                ensure!(
                    element.children.len() == 2,
                    "signal catch requires one definition and one config"
                );
                let config: SignalCatchConfig = message_configuration(element, "signalCatch")?;
                let signal_ref =
                    event_reference(element, "signalEventDefinition", target_namespace).map_err(
                        |error| XmlElementError {
                            message: error.to_string(),
                            element_id: Some(id.clone()),
                            offset: definition.offset,
                        },
                    )?;
                ProcessNodeKind::SignalCatch {
                    signal_ref,
                    output_mapping: config.output_mapping,
                }
            } else {
                ensure!(
                    element.children.len() == 2,
                    "message catch requires one definition and one config"
                );
                let config: MessageCatchConfig = message_configuration(element, "message")?;
                ProcessNodeKind::MessageCatch {
                    message_ref: event_reference(
                        element,
                        "messageEventDefinition",
                        target_namespace,
                    )?,
                    correlation_expression: config.correlation_expression,
                    output_mapping: config.output_mapping,
                }
            }
        }
        "intermediateThrowEvent" => {
            element.attrs_only(&["id", "name"])?;
            element.children_only(&[
                (BPMN, "messageEventDefinition"),
                (BPMN, "signalEventDefinition"),
                (BPMN, "linkEventDefinition"),
                (BPMN, "extensionElements"),
            ])?;
            if element.child(BPMN, "linkEventDefinition")?.is_some() {
                ensure!(element.children.len() == 1,
                    "Link Throw cannot have another event definition or extension");
                ProcessNodeKind::LinkThrow {
                    definition: link_definition_from_xml(element, target_namespace)?,
                }
            } else if let Some(definition) = element.child(BPMN, "signalEventDefinition")? {
                ensure!(
                    element.children.len() == 2,
                    "signal throw requires one definition and one config"
                );
                let config: SignalThrowConfig = message_configuration(element, "signalThrow")?;
                let signal_ref =
                    event_reference(element, "signalEventDefinition", target_namespace).map_err(
                        |error| XmlElementError {
                            message: error.to_string(),
                            element_id: Some(id.clone()),
                            offset: definition.offset,
                        },
                    )?;
                ProcessNodeKind::SignalThrow {
                    signal_ref,
                    payload_expression: config.payload_expression,
                    ttl_seconds: config.ttl_seconds,
                }
            } else {
                ensure!(
                    element.children.len() == 2,
                    "message throw requires one definition and one config"
                );
                let config: MessageThrowConfig = message_configuration(element, "message")?;
                ProcessNodeKind::MessageThrow {
                    message_ref: event_reference(
                        element,
                        "messageEventDefinition",
                        target_namespace,
                    )?,
                    target: config.target,
                    correlation_expression: config.correlation_expression,
                    payload_expression: config.payload_expression,
                    ttl_seconds: config.ttl_seconds,
                }
            }
        }
        "boundaryEvent" => {
            element.attrs_only(&["id", "name", "attachedToRef", "cancelActivity"])?;
            if let Some(definition) = element.child(BPMN, "signalEventDefinition")? {
                return Err(XmlElementError {
                    message: format!(
                        "boundary signal is unsupported at byte {}",
                        definition.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: definition.offset,
                }
                .into());
            }
            element.children_only(&[
                (BPMN, "timerEventDefinition"),
                (BPMN, "messageEventDefinition"),
                (BPMN, "errorEventDefinition"),
                (BPMN, "escalationEventDefinition"),
                (BPMN, "extensionElements"),
            ])?;
            let cancel_activity = match element.attr("cancelActivity") {
                None | Some("true" | "1") => true,
                Some("false" | "0") => false,
                Some(other) => {
                    return Err(XmlElementError {
                        message: format!(
                            "invalid boundary cancelActivity {other} at byte {}",
                            element.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: element.offset,
                    }
                    .into())
                }
            };
            if element.child(BPMN, "timerEventDefinition")?.is_some() {
                ensure!(
                    element.children.len() == 1,
                    "boundary timer cannot have another event definition"
                );
                ProcessNodeKind::BoundaryTimer {
                    attached_to_id: element.required("attachedToRef")?,
                    cancel_activity,
                    timer: parsed_timer()?,
                }
            } else if element.child(BPMN, "messageEventDefinition")?.is_some() {
                ensure!(
                    element.children.len() == 2,
                    "boundary message requires one definition and one config"
                );
                let config: MessageCatchConfig = message_configuration(element, "message")?;
                ProcessNodeKind::BoundaryMessage {
                    attached_to_id: element.required("attachedToRef")?,
                    cancel_activity,
                    message_ref: event_reference(
                        element,
                        "messageEventDefinition",
                        target_namespace,
                    )?,
                    correlation_expression: config.correlation_expression,
                    output_mapping: config.output_mapping,
                }
            } else if let Some(definition) = element.child(BPMN, "escalationEventDefinition")? {
                ensure!(
                    element.children.len() <= 2,
                    "boundary escalation has unsupported event definitions"
                );
                ensure!(
                    element
                        .children
                        .iter()
                        .all(|child| child.is(BPMN, "escalationEventDefinition")
                            || child.is(BPMN, "extensionElements")),
                    "boundary escalation cannot contain another event definition"
                );
                definition.attrs_only(&["escalationRef"])?;
                ensure!(
                    definition.children.is_empty() && definition.text.trim().is_empty(),
                    "escalation definition must be empty"
                );
                let output_mapping =
                    if let Some(extension) = element.child(BPMN, "extensionElements")? {
                        extension.attrs_only(&[])?;
                        extension.children_only(&[(TF, "outputMapping")])?;
                        ensure!(
                            extension.children.len() == 1,
                            "boundary escalation extension requires outputMapping"
                        );
                        mapping(extension, "outputMapping")?
                    } else {
                        BTreeMap::new()
                    };
                ProcessNodeKind::BoundaryEscalation {
                    attached_to_id: element.required("attachedToRef")?,
                    cancel_activity,
                    escalation_ref: if definition.attr("escalationRef").is_some() {
                        Some(definition.reference("escalationRef", target_namespace)?)
                    } else {
                        None
                    },
                    output_mapping,
                }
            } else {
                ensure!(
                    cancel_activity,
                    "boundary error must interrupt its activity"
                );
                ensure!(
                    element.child(BPMN, "timerEventDefinition")?.is_none()
                        && element.child(BPMN, "messageEventDefinition")?.is_none(),
                    "boundary error cannot contain another event definition"
                );
                let definition = element
                    .child(BPMN, "errorEventDefinition")?
                    .context("boundary error requires errorEventDefinition")?;
                definition.attrs_only(&["errorRef"])?;
                ensure!(
                    definition.children.is_empty() && definition.text.trim().is_empty(),
                    "error definition must be empty"
                );
                ensure!(
                    element.children.len() <= 2,
                    "boundary error has unsupported event definitions"
                );
                let output_mapping =
                    if let Some(extension) = element.child(BPMN, "extensionElements")? {
                        extension.attrs_only(&[])?;
                        extension.children_only(&[(TF, "outputMapping")])?;
                        ensure!(
                            extension.children.len() == 1,
                            "boundary error extension requires outputMapping"
                        );
                        mapping(extension, "outputMapping")?
                    } else {
                        BTreeMap::new()
                    };
                ProcessNodeKind::BoundaryError {
                    attached_to_id: element.required("attachedToRef")?,
                    error_ref: if definition.attr("errorRef").is_some() {
                        Some(definition.reference("errorRef", target_namespace)?)
                    } else {
                        None
                    },
                    output_mapping,
                }
            }
        }
        "endEvent" => {
            element.attrs_only(&["id", "name"])?;
            if let Some(child) = element.children.iter().find(|child| {
                !child.is(BPMN, "errorEventDefinition")
                    && !child.is(BPMN, "terminateEventDefinition")
            }) {
                return Err(XmlElementError {
                    message: format!(
                        "unsupported end event definition {{{}}}{} at byte {}",
                        child.ns, child.local, child.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: child.offset,
                }
                .into());
            }
            let terminate_definitions = element
                .children
                .iter()
                .filter(|child| child.ns == BPMN && child.local == "terminateEventDefinition")
                .collect::<Vec<_>>();
            if let Some(definition) = terminate_definitions.first() {
                if element.children.len() != 1 || terminate_definitions.len() != 1 {
                    let offending = element.children.get(1).unwrap_or(*definition);
                    return Err(XmlElementError {
                        message: format!(
                            "terminate end {} requires exactly one event definition at byte {}",
                            id, offending.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: offending.offset,
                    }
                    .into());
                }
                if let Err(error) = definition.attrs_only(&[]) {
                    return Err(XmlElementError {
                        message: format!(
                            "invalid terminate definition for {} at byte {}: {error}",
                            id, definition.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: definition.offset,
                    }
                    .into());
                }
                if !definition.children.is_empty() || !definition.text.trim().is_empty() {
                    return Err(XmlElementError {
                        message: format!(
                            "terminate definition for {} must be empty at byte {}",
                            id, definition.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: definition.offset,
                    }
                    .into());
                }
                ProcessNodeKind::TerminateEnd
            } else if element.child(BPMN, "errorEventDefinition")?.is_some() {
                ensure!(
                    element.children.len() == 1,
                    "error end requires one error definition"
                );
                ProcessNodeKind::ErrorEnd {
                    error_ref: event_reference(element, "errorEventDefinition", target_namespace)?,
                }
            } else {
                ProcessNodeKind::End
            }
        }
        "parallelGateway" => {
            element.attrs_only(&["id", "name", "gatewayDirection"])?;
            element.children_only(&[])?;
            ProcessNodeKind::ParallelGateway
        }
        "exclusiveGateway" => {
            element.attrs_only(&["id", "name", "default", "gatewayDirection"])?;
            element.children_only(&[])?;
            ProcessNodeKind::ExclusiveGateway {
                default_flow_id: element.attr("default").map(str::to_string),
            }
        }
        "inclusiveGateway" => {
            element.attrs_only(&["id", "name", "default", "gatewayDirection"])?;
            element.children_only(&[])?;
            ProcessNodeKind::InclusiveGateway {
                default_flow_id: element.attr("default").map(str::to_string),
            }
        }
        "eventBasedGateway" => {
            element.attrs_only(&[
                "id",
                "name",
                "gatewayDirection",
                "eventGatewayType",
                "instantiate",
            ])?;
            element.children_only(&[])?;
            ensure!(
                element
                    .attr("gatewayDirection")
                    .is_none_or(|value| value == "Diverging")
                    && element
                        .attr("eventGatewayType")
                        .is_none_or(|value| value == "Exclusive")
                    && element
                        .attr("instantiate")
                        .is_none_or(|value| value == "false"),
                "unsupported event gateway profile at byte {}",
                element.offset
            );
            ProcessNodeKind::EventBasedGateway
        }
        "userTask" => {
            element.attrs_only(&["id", "name"])?;
            element.children_only(&[
                (BPMN, "extensionElements"),
                (BPMN, "ioSpecification"),
                (BPMN, "dataInputAssociation"),
                (BPMN, "dataOutputAssociation"),
                (BPMN, "multiInstanceLoopCharacteristics"),
                (BPMN, "standardLoopCharacteristics"),
            ])?;
            let ext = element.child(BPMN, "extensionElements")?;
            let user = if let Some(ext) = ext {
                ext.attrs_only(&[])?;
                ext.children_only(&[(TF, "user"), (TF, "repeat")])?;
                ensure!(
                    ext.children.len()
                        == usize::from(ext.child(TF, "user")?.is_some())
                            + usize::from(ext.child(TF, "repeat")?.is_some()),
                    "user task has unsupported TentaFlow extensions"
                );
                ext.child(TF, "user")?
            } else {
                None
            };
            let (assignee_user_id, output_mapping, work) = if let Some(user) = user {
                user.attrs_only(&["assigneeUserId"])?;
                user.children_only(&[(TF, "outputMapping"), (TF, "work")])?;
                (
                    user.attr("assigneeUserId")
                        .filter(|id| !id.is_empty())
                        .map(str::to_string),
                    mapping(user, "outputMapping")?,
                    json_child(user, "work", &id)?,
                )
            } else {
                (None, BTreeMap::new(), None)
            };
            ProcessNodeKind::UserTask {
                assignee_user_id,
                output_mapping,
                work,
            }
        }
        "manualTask" => {
            element.attrs_only(&["id", "name"])?;
            for child in &element.children {
                if !child.is(BPMN, "documentation")
                    && !child.is(BPMN, "extensionElements")
                    && !child.is(BPMN, "ioSpecification")
                    && !child.is(BPMN, "dataInputAssociation")
                    && !child.is(BPMN, "dataOutputAssociation")
                    && !child.is(BPMN, "multiInstanceLoopCharacteristics")
                    && !child.is(BPMN, "standardLoopCharacteristics")
                {
                    return Err(XmlElementError {
                        message: format!("unsupported manual task child at byte {}", child.offset),
                        element_id: Some(id.clone()),
                        offset: child.offset,
                    }
                    .into());
                }
            }
            if !element.text.trim().is_empty() {
                return Err(XmlElementError {
                    message: format!(
                        "manual task {} has unsupported text at byte {}",
                        id, element.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                }
                .into());
            }
            let documentation = element.child(BPMN, "documentation")?;
            let instructions = if let Some(doc) = documentation {
                doc.attrs_only(&["textFormat"])?;
                if doc
                    .attr("textFormat")
                    .is_some_and(|format| format != "text/plain")
                    || !doc.children.is_empty()
                {
                    return Err(XmlElementError {
                        message: format!("invalid manual documentation at byte {}", doc.offset),
                        element_id: Some(id.clone()),
                        offset: doc.offset,
                    }
                    .into());
                }
                doc.text.clone()
            } else {
                String::new()
            };
            let ext = element
                .child(BPMN, "extensionElements")?
                .ok_or_else(|| XmlElementError {
                    message: format!(
                        "manual task {} requires TentaFlow manual marker at byte {}",
                        id, element.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                })?;
            let extension_position = usize::from(documentation.is_some());
            if documentation.is_some()
                && element
                    .children
                    .first()
                    .is_none_or(|first| !first.is(BPMN, "documentation"))
                || element
                    .children
                    .get(extension_position)
                    .is_none_or(|child| !child.is(BPMN, "extensionElements"))
            {
                let offending = element.children.get(extension_position).unwrap_or(ext);
                return Err(XmlElementError {
                    message: format!(
                        "manual task {} has invalid child order at byte {}",
                        id, offending.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: offending.offset,
                }
                .into());
            }
            ext.attrs_only(&[])?;
            if ext
                .children
                .first()
                .is_none_or(|child| !child.is(TF, "manual"))
                || ext.children.len()
                    != 1 + usize::from(
                        ext.children
                            .get(1)
                            .is_some_and(|child| child.is(TF, "repeat")),
                    )
            {
                let offending = ext
                    .children
                    .iter()
                    .enumerate()
                    .find(|(index, child)| {
                        !((index == &0 && child.is(TF, "manual"))
                            || (index == &1 && child.is(TF, "repeat")))
                    })
                    .map(|(_, child)| child)
                    .unwrap_or(ext);
                return Err(XmlElementError {
                    message: format!(
                        "manual task {} requires exactly one TentaFlow manual marker at byte {}",
                        id, offending.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: offending.offset,
                }
                .into());
            }
            let marker = &ext.children[0];
            if let Err(error) = marker.attrs_only(&["assigneeUserId"]) {
                return Err(XmlElementError {
                    message: format!("invalid manual marker at byte {}: {error}", marker.offset),
                    element_id: Some(id.clone()),
                    offset: marker.offset,
                }
                .into());
            }
            if !marker.children.is_empty() || !marker.text.trim().is_empty() {
                return Err(XmlElementError {
                    message: format!(
                        "manual marker has unsupported content at byte {}",
                        marker.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: marker.offset,
                }
                .into());
            }
            ProcessNodeKind::ManualTask {
                assignee_user_id: marker.attr("assigneeUserId").map(str::to_string),
                instructions,
            }
        }
        "sendTask" | "receiveTask" => {
            let receive = element.local == "receiveTask";
            element
                .attrs_only(if receive {
                    &["id", "name", "messageRef", "implementation", "instantiate"]
                } else {
                    &["id", "name", "messageRef", "implementation"]
                })
                .map_err(|error| XmlElementError {
                    message: format!(
                        "unsupported {} attribute at byte {}: {error}",
                        element.local, element.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                })?;
            if element.attr("implementation") != Some("##unspecified") {
                return Err(XmlElementError {
                    message: format!(
                        "{} {} requires implementation ##unspecified at byte {}",
                        element.local, id, element.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                }
                .into());
            }
            if receive && xml_boolean(element.attr("instantiate"), false, element, "instantiate")? {
                return Err(XmlElementError {
                    message: format!("receive task cannot instantiate at byte {}", element.offset),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                }
                .into());
            }
            if !element.text.trim().is_empty() {
                return Err(XmlElementError {
                    message: format!(
                        "{} has unsupported text at byte {}",
                        element.local, element.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                }
                .into());
            }
            for child in &element.children {
                if !child.is(BPMN, "extensionElements")
                    && !child.is(BPMN, "ioSpecification")
                    && !child.is(BPMN, "dataInputAssociation")
                    && !child.is(BPMN, "dataOutputAssociation")
                    && !child.is(BPMN, "multiInstanceLoopCharacteristics")
                    && !child.is(BPMN, "standardLoopCharacteristics")
                {
                    return Err(XmlElementError {
                        message: format!(
                            "unsupported {} child at byte {}",
                            element.local, child.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: child.offset,
                    }
                    .into());
                }
            }
            let marker = if receive { "receiveTask" } else { "sendTask" };
            let message_ref = element.reference("messageRef", target_namespace)?;
            if !element
                .qnames
                .get("messageRef")
                .is_some_and(|(uri, _)| uri == target_namespace)
            {
                return Err(XmlElementError {
                    message: format!(
                        "{} requires target-namespace messageRef QName at byte {}",
                        element.local, element.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                }
                .into());
            }
            if receive {
                let config: MessageCatchConfig = message_configuration(element, marker)?;
                ProcessNodeKind::ReceiveTask {
                    message_ref,
                    correlation_expression: config.correlation_expression,
                    output_mapping: config.output_mapping,
                }
            } else {
                let config: MessageThrowConfig = message_configuration(element, marker)?;
                ProcessNodeKind::SendTask {
                    message_ref,
                    target: config.target,
                    correlation_expression: config.correlation_expression,
                    payload_expression: config.payload_expression,
                    ttl_seconds: config.ttl_seconds,
                }
            }
        }
        "scriptTask" => {
            element.attrs_only(&["id", "name", "scriptFormat"])?;
            ensure!(
                element.attr("scriptFormat") == Some("application/vnd.tentaflow.cel"),
                "script task {} requires application/vnd.tentaflow.cel at byte {}",
                id,
                element.offset
            );
            for child in &element.children {
                if !child.is(BPMN, "extensionElements")
                    && !child.is(BPMN, "script")
                    && !child.is(BPMN, "ioSpecification")
                    && !child.is(BPMN, "dataInputAssociation")
                    && !child.is(BPMN, "dataOutputAssociation")
                    && !child.is(BPMN, "multiInstanceLoopCharacteristics")
                    && !child.is(BPMN, "standardLoopCharacteristics")
                {
                    return Err(XmlElementError {
                        message: format!("unsupported script task child at byte {}", child.offset),
                        element_id: Some(id.clone()),
                        offset: child.offset,
                    }
                    .into());
                }
            }
            ensure!(
                element.text.trim().is_empty(),
                "script task {} has text outside its body",
                id
            );
            let body = element
                .child(BPMN, "script")?
                .with_context(|| format!("script task {} requires a script body", id))?;
            if element
                .children
                .last()
                .is_none_or(|last| !last.is(BPMN, "script"))
            {
                let offending = element.children.last().expect("script body exists");
                return Err(XmlElementError {
                    message: format!(
                        "script task {} has invalid child order at byte {}",
                        id, offending.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: offending.offset,
                }
                .into());
            }
            body.attrs_only(&[])?;
            if let Some(child) = body.children.first() {
                return Err(XmlElementError {
                    message: format!(
                        "script task {} body must contain only text at byte {}",
                        id, child.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: child.offset,
                }
                .into());
            }
            ensure!(
                !body.text.trim().is_empty(),
                "script task {} requires a nonempty body",
                id
            );
            let output_mapping = if let Some(ext) = element.child(BPMN, "extensionElements")? {
                ext.attrs_only(&[])?;
                let mut config = None;
                let mut repeat = None;
                if ext.children.is_empty() {
                    return Err(XmlElementError {
                        message: format!("empty script extension at byte {}", ext.offset),
                        element_id: Some(id.clone()),
                        offset: ext.offset,
                    }
                    .into());
                }
                for child in &ext.children {
                    if child.is(TF, "scriptTask") && config.is_none() && repeat.is_none() {
                        config = Some(child);
                    } else if child.is(TF, "repeat") && repeat.is_none() {
                        repeat = Some(child);
                    } else {
                        return Err(XmlElementError {
                            message: format!(
                                "invalid or duplicate script extension at byte {}",
                                child.offset
                            ),
                            element_id: Some(id.clone()),
                            offset: child.offset,
                        }
                        .into());
                    }
                }
                if let Some(config) = config {
                    config.attrs_only(&[])?;
                    for child in &config.children {
                        if !child.is(TF, "outputMapping") {
                            return Err(XmlElementError {
                                message: format!(
                                    "unsupported script mapping at byte {}",
                                    child.offset
                                ),
                                element_id: Some(id.clone()),
                                offset: child.offset,
                            }
                            .into());
                        }
                    }
                    if let Some(duplicate) = config.children.get(1) {
                        return Err(XmlElementError {
                            message: format!(
                                "duplicate script mapping at byte {}",
                                duplicate.offset
                            ),
                            element_id: Some(id.clone()),
                            offset: duplicate.offset,
                        }
                        .into());
                    }
                    ensure!(
                        config.children.len() == 1,
                        "script task {} needs one output mapping",
                        id
                    );
                    let mapping_element = config
                        .child(TF, "outputMapping")?
                        .expect("validated script mapping");
                    let output_mapping = mapping(config, "outputMapping").map_err(|error| {
                        if error.downcast_ref::<XmlElementError>().is_some() {
                            error
                        } else {
                            XmlElementError {
                                message: format!(
                                    "invalid script mapping at byte {}: {error}",
                                    mapping_element.offset
                                ),
                                element_id: Some(id.clone()),
                                offset: mapping_element.offset,
                            }
                            .into()
                        }
                    })?;
                    if !output_mapping.is_empty()
                        && element
                            .child(BPMN, "multiInstanceLoopCharacteristics")?
                            .is_some()
                    {
                        return Err(XmlElementError {
                            message: format!("script task {} multi-instance requires empty output mapping at byte {}", id, mapping_element.offset),
                            element_id: Some(id.clone()), offset: mapping_element.offset,
                        }.into());
                    }
                    output_mapping
                } else {
                    BTreeMap::new()
                }
            } else {
                BTreeMap::new()
            };
            ProcessNodeKind::ScriptTask {
                script: body.text.clone(),
                output_mapping,
            }
        }
        "serviceTask" => {
            element.attrs_only(&["id", "name"])?;
            element.children_only(&[
                (BPMN, "extensionElements"),
                (BPMN, "ioSpecification"),
                (BPMN, "dataInputAssociation"),
                (BPMN, "dataOutputAssociation"),
                (BPMN, "multiInstanceLoopCharacteristics"),
                (BPMN, "standardLoopCharacteristics"),
            ])?;
            let ext = element
                .child(BPMN, "extensionElements")?
                .context("service task requires TentaFlow extension")?;
            ext.attrs_only(&[])?;
            ext.children_only(&[(TF, "service"), (TF, "repeat")])?;
            ensure!(
                ext.children.len() == 1 + usize::from(ext.child(TF, "repeat")?.is_some()),
                "service task requires exactly one TentaFlow service extension"
            );
            let service = ext
                .child(TF, "service")?
                .expect("validated service extension");
            service.attrs_only(&[
                "flowId",
                "implementation",
                "addonId",
                "toolName",
                "nodeType",
                "agentId",
                "maxIterations",
                "origin",
                "timeoutSeconds",
                "verification",
                "verificationFlowId",
                "verificationAgentId",
                "onFailure",
            ])?;
            service.children_only(&[
                (TF, "inputMapping"),
                (TF, "outputMapping"),
                (TF, "condition"),
                (TF, "criteria"),
                (TF, "resultExpression"),
                (TF, "blockConfig"),
                (TF, "agentConfig"),
                (TF, "retry"),
            ])?;
            let retry = service
                .child(TF, "retry")?
                .map(retry_policy_from_xml)
                .transpose()?;
            let result_expression = service
                .child(TF, "resultExpression")?
                .map(|result| -> Result<String> {
                    result.attrs_only(&[])?;
                    ensure!(result.children.is_empty(), "result expression must be text");
                    Ok(result.text.clone())
                })
                .transpose()?;
            let verification = match service.attr("verification").unwrap_or("human") {
                "human" => ActivityVerification::Human,
                "condition" => {
                    let condition = service
                        .child(TF, "condition")?
                        .context("condition verification requires expression")?;
                    condition.attrs_only(&[])?;
                    ensure!(
                        condition.children.is_empty(),
                        "verification condition must be text"
                    );
                    ActivityVerification::Condition {
                        expression: condition.text.clone(),
                    }
                }
                "test" => ActivityVerification::Test {
                    flow_id: service.required("verificationFlowId")?,
                    on_failure: verification_failure(service)?,
                },
                "critic" => {
                    let criteria = service
                        .child(TF, "criteria")?
                        .context("critic verification requires criteria")?;
                    criteria.attrs_only(&[])?;
                    ensure!(criteria.children.is_empty(), "critic criteria must be text");
                    ActivityVerification::Critic {
                        agent_id: service.required("verificationAgentId")?,
                        criteria: criteria.text.clone(),
                        on_failure: verification_failure(service)?,
                    }
                }
                other => bail!(
                    "unsupported verification {other} at byte {}",
                    service.offset
                ),
            };
            if !matches!(verification, ActivityVerification::Condition { .. }) {
                ensure!(
                    service.child(TF, "condition")?.is_none(),
                    "only condition verification can have a condition"
                );
            }
            if !matches!(verification, ActivityVerification::Test { .. }) {
                ensure!(
                    service.attr("verificationFlowId").is_none(),
                    "only test verification can name a verification flow"
                );
            }
            if !matches!(verification, ActivityVerification::Critic { .. }) {
                ensure!(
                    service.attr("verificationAgentId").is_none()
                        && service.child(TF, "criteria")?.is_none(),
                    "only critic verification can name a critic or criteria"
                );
            }
            if verification.automatic().is_none() {
                ensure!(
                    service.attr("onFailure").is_none(),
                    "only test and critic verification can choose what a rejection becomes"
                );
            }
            let (flow_id, implementation) = match service.attr("implementation").unwrap_or("flow") {
                "flow" => {
                    ensure!(
                        service.attr("addonId").is_none()
                            && service.attr("toolName").is_none()
                            && service.attr("nodeType").is_none()
                            && service.attr("agentId").is_none()
                            && service.child(TF, "blockConfig")?.is_none()
                            && service.child(TF, "agentConfig")?.is_none()
                            && service.attr("origin").is_none(),
                        "flow service cannot name an addon tool, a block or an agent"
                    );
                    (service.required("flowId")?, ServiceImplementation::Flow)
                }
                "block" => {
                    ensure!(
                        service.attr("flowId").is_none()
                            && service.attr("addonId").is_none()
                            && service.attr("toolName").is_none()
                            && service.attr("agentId").is_none()
                            && service.child(TF, "agentConfig")?.is_none()
                            && service.attr("origin").is_none(),
                        "block service cannot name a flow, an addon tool or an agent"
                    );
                    let config = match service.child(TF, "blockConfig")? {
                        None => serde_json::json!({}),
                        Some(config) => {
                            config.attrs_only(&[])?;
                            ensure!(config.children.is_empty(), "block configuration must be text");
                            serde_json::from_str(config.text.trim())
                                .context("block configuration is not valid JSON")?
                        }
                    };
                    (
                        String::new(),
                        ServiceImplementation::Block {
                            node_type: service.required("nodeType")?,
                            config,
                        },
                    )
                }
                "tool" => {
                    ensure!(
                        service.attr("flowId").is_none()
                            && service.attr("nodeType").is_none()
                            && service.attr("agentId").is_none()
                            && service.child(TF, "blockConfig")?.is_none()
                            && service.child(TF, "agentConfig")?.is_none()
                            && service.attr("origin").is_none(),
                        "tool service cannot name a flow, a block or an agent"
                    );
                    (
                        String::new(),
                        ServiceImplementation::AddonTool {
                            addon_id: service.required("addonId")?,
                            tool_name: service.required("toolName")?,
                        },
                    )
                }
                "agent" => {
                    ensure!(
                        service.attr("flowId").is_none()
                            && service.attr("addonId").is_none()
                            && service.attr("toolName").is_none()
                            && service.attr("nodeType").is_none()
                            && service.child(TF, "blockConfig")?.is_none()
                            && service.attr("origin").is_none(),
                        "agent service cannot name a flow, an addon tool or a block"
                    );
                    let config = service
                        .child(TF, "agentConfig")?
                        .context("agent service requires its agentConfig")?;
                    config.attrs_only(&[])?;
                    ensure!(config.children.is_empty(), "agent configuration must be text");
                    let config: AgentConfigXml = serde_json::from_str(config.text.trim())
                        .context("agent configuration is not valid JSON")?;
                    (
                        String::new(),
                        ServiceImplementation::Agent {
                            agent_id: service.required("agentId")?,
                            goal_expression: config.goal_expression,
                            allowed_tools: config.allowed_tools,
                            max_iterations: service
                                .required("maxIterations")?
                                .parse()
                                .context("invalid agent iteration budget")?,
                            output_schema: config.output_schema,
                        },
                    )
                }
                "unbound" => {
                    ensure!(
                        service.attr("flowId").is_none()
                            && service.attr("addonId").is_none()
                            && service.attr("toolName").is_none()
                            && service.attr("nodeType").is_none()
                            && service.attr("agentId").is_none()
                            && service.child(TF, "blockConfig")?.is_none()
                            && service.child(TF, "agentConfig")?.is_none(),
                        "unbound service cannot name a flow, an addon tool, a block or an agent"
                    );
                    (
                        String::new(),
                        ServiceImplementation::Unbound {
                            origin: service.required("origin")?,
                        },
                    )
                }
                other => bail!(
                    "unsupported service implementation {other} at byte {}",
                    service.offset
                ),
            };
            ProcessNodeKind::ServiceTask {
                flow_id,
                input_mapping: mapping(service, "inputMapping")?,
                output_mapping: mapping(service, "outputMapping")?,
                verification,
                timeout_seconds: service
                    .required("timeoutSeconds")?
                    .parse()
                    .context("invalid service timeout")?,
                result_expression,
                implementation,
                retry,
            }
        }
        "subProcess" => {
            element.attrs_only(&["id", "name", "triggeredByEvent"])?;
            ensure!(
                element
                    .attr("triggeredByEvent")
                    .is_none_or(|value| value == "false"),
                "event subprocess {} is unsupported at byte {}",
                id,
                element.offset
            );
            for child in &element.children {
                if !GRAPH_ELEMENTS.contains(&(child.ns.as_str(), child.local.as_str()))
                    && !child.is(BPMN, "ioSpecification")
                    && !child.is(BPMN, "dataInputAssociation")
                    && !child.is(BPMN, "dataOutputAssociation")
                    && !child.is(BPMN, "multiInstanceLoopCharacteristics")
                    && !child.is(BPMN, "standardLoopCharacteristics")
                {
                    return Err(XmlElementError {
                        message: format!("unsupported subprocess child at byte {}", child.offset),
                        element_id: Some(id.clone()),
                        offset: child.offset,
                    }
                    .into());
                }
            }
            let extension = element
                .child(BPMN, "extensionElements")?
                .context("embedded subprocess requires TentaFlow extension")?;
            extension.attrs_only(&[])?;
            extension.children_only(&[(TF, "subProcess"), (TF, "repeat")])?;
            ensure!(extension.children.first().is_some_and(|child| child.is(TF, "subProcess"))
                && extension.children.len() == 1 + usize::from(extension.child(TF, "repeat")?.is_some()),
                "embedded subprocess requires one TentaFlow extension before optional repeat binding");
            let config = extension
                .child(TF, "subProcess")?
                .expect("validated subprocess extension");
            config.attrs_only(&[])?;
            config.children_only(&[
                (TF, "variables"),
                (TF, "inputMapping"),
                (TF, "outputMapping"),
            ])?;
            let variables = config
                .child(TF, "variables")?
                .context("subprocess requires local variables")?;
            variables.attrs_only(&[])?;
            ensure!(
                variables.children.is_empty() && variables.text.len() <= MAX_VARIABLE_BYTES,
                "invalid subprocess variables at byte {}",
                variables.offset
            );
            let variables: BTreeMap<String, serde_json::Value> =
                serde_json::from_str(variables.text.trim()).map_err(|error| XmlElementError {
                    message: format!(
                        "invalid subprocess variables at byte {}: {error}",
                        variables.offset
                    ),
                    element_id: Some(id.clone()),
                    offset: variables.offset,
                })?;
            validate_variables(&serde_json::to_value(&variables)?)?;
            let (nodes, sequence_flows) = graph_from_xml(element, target_namespace)?;
            ProcessNodeKind::SubProcess {
                body: ProcessSubProcess {
                    modeling: body_modeling_from_xml(element, target_namespace)?,
                    nodes,
                    sequence_flows,
                    variables,
                    diagram: ProcessDiagram::default(),
                },
                input_mapping: mapping(config, "inputMapping")?,
                output_mapping: mapping(config, "outputMapping")?,
            }
        }
        "callActivity" => {
            element.attrs_only(&["id", "name", "calledElement"])?;
            element.children_only(&[
                (BPMN, "extensionElements"),
                (BPMN, "ioSpecification"),
                (BPMN, "dataInputAssociation"),
                (BPMN, "dataOutputAssociation"),
                (BPMN, "multiInstanceLoopCharacteristics"),
                (BPMN, "standardLoopCharacteristics"),
            ])?;
            ensure!(
                element.text.trim().is_empty(),
                "call activity {} has unsupported text at byte {}",
                id,
                element.offset
            );
            let (namespace_uri, process_id) =
                element
                    .qnames
                    .get("calledElement")
                    .ok_or_else(|| XmlElementError {
                        message: format!(
                            "call activity requires a bound calledElement QName at byte {}",
                            element.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: element.offset,
                    })?;
            ensure!(
                !namespace_uri.is_empty(),
                "call activity {} has unbound calledElement at byte {}",
                id,
                element.offset
            );
            let extension =
                element
                    .child(BPMN, "extensionElements")?
                    .ok_or_else(|| XmlElementError {
                        message: format!(
                            "call activity requires a private TentaFlow target binding at byte {}",
                            element.offset
                        ),
                        element_id: Some(id.clone()),
                        offset: element.offset,
                    })?;
            extension.attrs_only(&[])?;
            extension.children_only(&[(TF, "callActivity"), (TF, "repeat")])?;
            ensure!(
                extension
                    .children
                    .first()
                    .is_some_and(|child| child.is(TF, "callActivity"))
                    && extension.children.len()
                        == 1 + usize::from(extension.child(TF, "repeat")?.is_some()),
                "call activity {} requires exactly one private target binding",
                id
            );
            let binding = extension
                .child(TF, "callActivity")?
                .expect("validated call binding");
            binding.attrs_only(&["definitionId", "version", "localBody"])?;
            binding.children_only(&[(TF, "inputMapping"), (TF, "outputMapping")])?;
            ensure!(
                binding.text.trim().is_empty(),
                "call activity {} has unsupported binding text at byte {}",
                id,
                binding.offset
            );
            let target_attribute = |name: &str| {
                binding.attr(name).ok_or_else(|| XmlElementError {
                    message: format!("call activity requires {name} at byte {}", binding.offset),
                    element_id: Some(id.clone()),
                    offset: binding.offset,
                })
            };
            let called_element = ProcessCallableReference {
                namespace_uri: namespace_uri.clone(),
                process_id: process_id.clone(),
            };
            let target = if let Some(local) = binding.attr("localBody") {
                ensure!(
                    local == "true"
                        && binding.attr("definitionId").is_none()
                        && binding.attr("version").is_none(),
                    "local call {} has mixed or false target markers at byte {}",
                    id,
                    binding.offset
                );
                ProcessCallTarget::LocalBody { called_element }
            } else {
                let definition_id = target_attribute("definitionId")?.to_string();
                let version =
                    target_attribute("version")?
                        .parse()
                        .map_err(|error| XmlElementError {
                            message: format!(
                                "invalid call version at byte {}: {error}",
                                binding.offset
                            ),
                            element_id: Some(id.clone()),
                            offset: binding.offset,
                        })?;
                ProcessCallTarget::PublishedBody {
                    definition_id,
                    version,
                    called_element,
                }
            };
            ProcessNodeKind::CallActivity(ProcessCallActivity {
                target,
                input_mapping: mapping(binding, "inputMapping")?,
                output_mapping: mapping(binding, "outputMapping")?,
            })
        }
        other => bail!("unsupported BPMN node {other} at byte {}", element.offset),
    };
    match &kind {
        ProcessNodeKind::TimerStart { timer }
        | ProcessNodeKind::TimerCatch { timer }
        | ProcessNodeKind::BoundaryTimer { timer, .. } => {
            validate_timer_spec(timer, matches!(&kind, ProcessNodeKind::TimerStart { .. }))
                .map_err(|error| XmlElementError {
                    message: format!("invalid timer rule at byte {}: {error}", element.offset),
                    element_id: Some(id.clone()),
                    offset: element.offset,
                })?;
        }
        _ => {}
    }
    let repeat = if matches!(
        kind,
        ProcessNodeKind::UserTask { .. }
            | ProcessNodeKind::ServiceTask { .. }
            | ProcessNodeKind::ManualTask { .. }
            | ProcessNodeKind::SendTask { .. }
            | ProcessNodeKind::ReceiveTask { .. }
            | ProcessNodeKind::SubProcess { .. }
            | ProcessNodeKind::CallActivity(..)
            | ProcessNodeKind::ScriptTask { .. }
    ) {
        repeat_from_xml(element, target_namespace).map_err(|error| {
            if error.downcast_ref::<XmlElementError>().is_some() {
                return error;
            }
            let message = error.to_string();
            let mentioned_offset = message.rsplit_once("at byte ").and_then(|(_, suffix)| {
                suffix
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<usize>()
                    .ok()
            });
            let contains_offset = |offset: usize| {
                fn visit(element: &Element, offset: usize) -> bool {
                    element.offset == offset
                        || element.children.iter().any(|child| visit(child, offset))
                }
                visit(element, offset)
            };
            let offset = mentioned_offset
                .filter(|offset| contains_offset(*offset))
                .unwrap_or(element.offset);
            XmlElementError {
                message,
                element_id: Some(id.clone()),
                offset,
            }
            .into()
        })?
    } else {
        None
    };
    let activity_io = activity_io_from_xml(element).map_err(|error| XmlElementError {
            message: error.to_string(),
            element_id: Some(id.clone()),
            offset: element
                .child(BPMN, "ioSpecification")
                .ok()
                .flatten()
                .map_or(element.offset, |io| io.offset),
        })?;
    Ok(ProcessNode {
        activity_io,
        repeat,
        id,
        name,
        kind,
    })
}

fn diagram_from_xml(
    element: &Element,
    process_id: &str,
    modeling_ids: &HashSet<String>,
    association_ids: &HashSet<String>,
) -> Result<ProcessDiagram> {
    element.attrs_only(&["id"])?;
    element.children_only(&[(BPMNDI, "BPMNPlane")])?;
    ensure!(
        element.children.len() == 1,
        "BPMNDiagram requires one plane"
    );
    let plane = element
        .child(BPMNDI, "BPMNPlane")?
        .expect("validated plane");
    plane.attrs_only(&["id", "bpmnElement"])?;
    ensure!(
        plane.attr("bpmnElement") == Some(process_id),
        "BPMNPlane references a different process"
    );
    plane.children_only(&[(BPMNDI, "BPMNShape"), (BPMNDI, "BPMNEdge")])?;
    let mut diagram = ProcessDiagram::default();
    for child in &plane.children {
        if child.is(BPMNDI, "BPMNShape") {
            child.attrs_only(&["id", "bpmnElement", "isExpanded"])?;
            if let Some(expanded) = child.attr("isExpanded") {
                if expanded != "false" && expanded != "0" {
                    return Err(XmlElementError {
                        message: format!(
                            "expanded subprocess diagram is unsupported at byte {}",
                            child.offset
                        ),
                        element_id: Some(child.required("bpmnElement")?),
                        offset: child.offset,
                    }
                    .into());
                }
            }
            child.children_only(&[(DC, "Bounds")])?;
            ensure!(child.children.len() == 1, "BPMNShape requires Bounds");
            let bounds = child.child(DC, "Bounds")?.expect("validated Bounds");
            bounds.attrs_only(&["x", "y", "width", "height"])?;
            ensure!(bounds.children.is_empty(), "Bounds cannot contain elements");
            let element_id = child.required("bpmnElement")?;
            let x = bounds.required("x")?.parse()?;
            let y = bounds.required("y")?.parse()?;
            let width = bounds.required("width")?.parse()?;
            let height = bounds.required("height")?.parse()?;
            if modeling_ids.contains(&element_id) {
                diagram.modeling_shapes.push(ProcessModelingShape {
                    di_id: child.required("id")?,
                    element_id,
                    x,
                    y,
                    width,
                    height,
                });
            } else {
                diagram.shapes.push(ProcessShape {
                    element_id,
                    x,
                    y,
                    width,
                    height,
                });
            }
        } else {
            child.attrs_only(&["id", "bpmnElement"])?;
            child.children_only(&[(DI, "waypoint")])?;
            let mut waypoints = Vec::new();
            for point in &child.children {
                point.attrs_only(&["x", "y"])?;
                ensure!(
                    point.children.is_empty(),
                    "waypoint cannot contain elements"
                );
                waypoints.push(ProcessPoint {
                    x: point.required("x")?.parse()?,
                    y: point.required("y")?.parse()?,
                });
            }
            let element_id = child.required("bpmnElement")?;
            if association_ids.contains(&element_id) {
                diagram.modeling_edges.push(ProcessModelingEdge {
                    di_id: child.required("id")?,
                    element_id,
                    waypoints,
                });
            } else {
                diagram.edges.push(ProcessEdgeDiagram {
                    sequence_flow_id: element_id,
                    waypoints,
                });
            }
        }
    }
    Ok(diagram)
}

fn partition_body_diagram(body: &mut ProcessSubProcess, diagram: &mut ProcessDiagram) {
    for node in &mut body.nodes {
        if let ProcessNodeKind::SubProcess { body: child, .. } = &mut node.kind {
            partition_body_diagram(child, diagram);
        }
    }
    let node_ids: HashSet<&str> = body.nodes.iter().map(|node| node.id.as_str()).collect();
    let flow_ids: HashSet<&str> = body
        .sequence_flows
        .iter()
        .map(|flow| flow.id.as_str())
        .collect();
    let (owned_shapes, remaining_shapes) = std::mem::take(&mut diagram.shapes)
        .into_iter()
        .partition(|shape| node_ids.contains(shape.element_id.as_str()));
    let (owned_edges, remaining_edges) = std::mem::take(&mut diagram.edges)
        .into_iter()
        .partition(|edge| flow_ids.contains(edge.sequence_flow_id.as_str()));
    let mut modeling_ids = HashSet::new();
    let mut association_ids = HashSet::new();
    if let Some(modeling) = &body.modeling {
        fn lane_ids(sets: &[ProcessLaneSet], ids: &mut HashSet<String>) {
            for set in sets {
                for lane in &set.lanes {
                    ids.insert(lane.id.clone());
                    lane_ids(&lane.child_lane_sets, ids);
                }
            }
        }
        lane_ids(&modeling.lane_sets, &mut modeling_ids);
        modeling_ids.extend(
            modeling
                .data_object_references
                .iter()
                .map(|item| item.id.clone()),
        );
        modeling_ids.extend(
            modeling
                .data_store_references
                .iter()
                .map(|item| item.id.clone()),
        );
        modeling_ids.extend(modeling.text_annotations.iter().map(|item| item.id.clone()));
        association_ids.extend(modeling.associations.iter().map(|item| item.id.clone()));
    }
    let (modeling_shapes, other_modeling_shapes) = std::mem::take(&mut diagram.modeling_shapes)
        .into_iter()
        .partition(|shape| modeling_ids.contains(&shape.element_id));
    let (modeling_edges, other_modeling_edges) = std::mem::take(&mut diagram.modeling_edges)
        .into_iter()
        .partition(|edge| association_ids.contains(&edge.element_id));
    body.diagram = ProcessDiagram {
        modeling_shapes: Vec::new(),
        modeling_edges: Vec::new(),
        shapes: owned_shapes,
        edges: owned_edges,
    };
    body.diagram.modeling_shapes = modeling_shapes;
    body.diagram.modeling_edges = modeling_edges;
    diagram.shapes = remaining_shapes;
    diagram.edges = remaining_edges;
    diagram.modeling_shapes = other_modeling_shapes;
    diagram.modeling_edges = other_modeling_edges;
}

fn lane_set_from_xml(element: &Element) -> Result<ProcessLaneSet> {
    element.attrs_only(&["id"])?;
    element.children_only(&[(BPMN, "lane")])?;
    let mut lanes = Vec::new();
    for lane in &element.children {
        lane.attrs_only(&["id", "name"])?;
        lane.children_only(&[(BPMN, "flowNodeRef"), (BPMN, "childLaneSet")])?;
        let mut flow_node_refs = Vec::new();
        let mut child_lane_sets = Vec::new();
        for child in &lane.children {
            if child.is(BPMN, "flowNodeRef") {
                child.attrs_only(&[])?;
                ensure!(child.children.is_empty(), "flowNodeRef must be text");
                flow_node_refs.push(child.text.trim().to_string());
            } else {
                child_lane_sets.push(lane_set_from_xml(child)?);
            }
        }
        lanes.push(ProcessLane {
            id: lane.required("id")?,
            name: lane.attr("name").map(str::to_string),
            flow_node_refs,
            child_lane_sets,
        });
    }
    Ok(ProcessLaneSet {
        id: element.required("id")?,
        lanes,
    })
}

fn body_modeling_from_xml(element: &Element, namespace: &str) -> Result<Option<ProcessBodyModeling>> {
    let mut modeling = ProcessBodyModeling::default();
    for child in &element.children {
        match (child.ns.as_str(), child.local.as_str()) {
            (BPMN, "laneSet") => modeling.lane_sets.push(lane_set_from_xml(child)?),
            (BPMN, "dataObject") => {
                child.attrs_only(&["id", "name"])?;
                ensure!(
                    child.children.is_empty() && child.text.trim().is_empty(),
                    "dataObject must be empty"
                );
                modeling.data_objects.push(ProcessDataObject {
                    id: child.required("id")?,
                    name: child.attr("name").map(str::to_string),
                });
            }
            (BPMN, "dataObjectReference") => {
                child.attrs_only(&["id", "name", "dataObjectRef"])?;
                child.children_only(&[(BPMN, "extensionElements")])?;
                let variable_binding_key = child
                    .child(BPMN, "extensionElements")?
                    .map(|extension| {
                        extension.attrs_only(&[])?;
                        extension.children_only(&[(TF, "variableBinding")])?;
                        ensure!(
                            extension.children.len() == 1,
                            "dataObjectReference requires one variableBinding"
                        );
                        let binding = extension
                            .child(TF, "variableBinding")?
                            .expect("validated variable binding");
                        binding.attrs_only(&["key"])?;
                        ensure!(
                            binding.children.is_empty() && binding.text.trim().is_empty(),
                            "variableBinding must be empty"
                        );
                        binding.required("key")
                    })
                    .transpose()?;
                modeling
                    .data_object_references
                    .push(ProcessDataObjectReference {
                        id: child.required("id")?,
                        name: child.attr("name").map(str::to_string),
                        data_object_ref: child.required("dataObjectRef")?,
                        variable_binding_key,
                    });
            }
            (BPMN, "dataStoreReference") => {
                child.attrs_only(&["id", "name", "dataStoreRef"]).map_err(|error| XmlElementError {
                    message: error.to_string(),
                    element_id: child.attr("id").map(str::to_string),
                    offset: child.offset,
                })?;
                if !child.children.is_empty() || !child.text.trim().is_empty() {
                    let offending = child.children.first().unwrap_or(child);
                    return Err(XmlElementError {
                        message: format!("unsupported dataStoreReference content at byte {}", offending.offset),
                        element_id: child.attr("id").map(str::to_string),
                        offset: offending.offset,
                    }.into());
                }
                let (uri, _) = child.qnames.get("dataStoreRef").ok_or_else(|| XmlElementError {
                    message: format!("dataStoreReference requires dataStoreRef QName at byte {}", child.offset),
                    element_id: child.attr("id").map(str::to_string),
                    offset: child.offset,
                })?;
                if uri != namespace {
                    return Err(XmlElementError {
                        message: format!("foreign dataStoreRef QName at byte {}", child.offset),
                        element_id: child.attr("id").map(str::to_string),
                        offset: child.offset,
                    }.into());
                }
                modeling.data_store_references.push(ProcessDataStoreReference {
                    id: child.required("id")?,
                    name: child.attr("name").map(str::to_string),
                    data_store_ref: child.reference("dataStoreRef", namespace)?,
                });
            }
            (BPMN, "textAnnotation") => {
                child.attrs_only(&["id", "textFormat"])?;
                ensure!(
                    child
                        .attr("textFormat")
                        .is_none_or(|format| format == "text/plain"),
                    "unsupported annotation text format"
                );
                child.children_only(&[(BPMN, "text")])?;
                let text = child
                    .child(BPMN, "text")?
                    .context("textAnnotation requires text")?;
                text.attrs_only(&[])?;
                ensure!(
                    text.children.is_empty(),
                    "annotation text must be plain text"
                );
                modeling.text_annotations.push(ProcessTextAnnotation {
                    id: child.required("id")?,
                    text: text.text.clone(),
                });
            }
            (BPMN, "association") => {
                child.attrs_only(&["id", "sourceRef", "targetRef"])?;
                ensure!(
                    child.children.is_empty() && child.text.trim().is_empty(),
                    "association must be empty"
                );
                modeling.associations.push(ProcessAssociation {
                    id: child.required("id")?,
                    source_ref: child.required("sourceRef")?,
                    target_ref: child.required("targetRef")?,
                });
            }
            _ => {}
        }
    }
    Ok((!modeling.lane_sets.is_empty()
        || !modeling.data_objects.is_empty()
        || !modeling.data_object_references.is_empty()
        || !modeling.data_store_references.is_empty()
        || !modeling.text_annotations.is_empty()
        || !modeling.associations.is_empty())
    .then_some(modeling))
}

fn modeling_element_ids(
    element: &Element,
    shapes: &mut HashSet<String>,
    edges: &mut HashSet<String>,
) {
    if element.ns == BPMN {
        if matches!(
            element.local.as_str(),
            "lane" | "dataObjectReference" | "dataStoreReference" | "textAnnotation"
        ) {
            if let Some(id) = element.attr("id") {
                shapes.insert(id.to_string());
            }
        } else if element.local == "association" {
            if let Some(id) = element.attr("id") {
                edges.insert(id.to_string());
            }
        }
    }
    for child in &element.children {
        modeling_element_ids(child, shapes, edges);
    }
}

fn graph_from_xml(
    element: &Element,
    namespace: &str,
) -> Result<(Vec<ProcessNode>, Vec<ProcessSequenceFlow>)> {
    let mut nodes = Vec::new();
    let mut sequence_flows = Vec::new();
    let mut boundary_references = Vec::new();
    for child in &element.children {
        if child.is(BPMN, "extensionElements") {
            continue;
        }
        if [
            "laneSet",
            "dataObject",
            "dataObjectReference",
            "dataStoreReference",
            "association",
            "textAnnotation",
        ]
        .iter()
        .any(|local| child.is(BPMN, local))
        {
            continue;
        }
        if element.is(BPMN, "subProcess")
            && (child.is(BPMN, "ioSpecification")
                || child.is(BPMN, "dataInputAssociation")
                || child.is(BPMN, "dataOutputAssociation")
                || child.is(BPMN, "multiInstanceLoopCharacteristics")
                || child.is(BPMN, "standardLoopCharacteristics"))
        {
            continue;
        }
        if child.is(BPMN, "sequenceFlow") {
            child.attrs_only(&["id", "sourceRef", "targetRef"])?;
            child.children_only(&[(BPMN, "extensionElements"), (BPMN, "conditionExpression")])?;
            ensure!(
                child.children.len() <= 2
                    && child
                        .children
                        .first()
                        .is_none_or(|first| !first.is(BPMN, "conditionExpression")
                            || child.children.len() == 1),
                "sequence flow has invalid extension or condition order"
            );
            let call_start_node_id = child
                .child(BPMN, "extensionElements")?
                .map(|extension| {
                    extension.attrs_only(&[])?;
                    extension.children_only(&[(TF, "callStart")])?;
                    ensure!(
                        extension.children.len() == 1,
                        "sequence flow extension requires one callStart marker"
                    );
                    let marker = extension
                        .child(TF, "callStart")?
                        .expect("validated callStart");
                    marker.attrs_only(&["startNodeId"])?;
                    ensure!(
                        marker.children.is_empty() && marker.text.trim().is_empty(),
                        "callStart marker must be empty"
                    );
                    marker.required("startNodeId")
                })
                .transpose()?;
            let condition = child
                .child(BPMN, "conditionExpression")?
                .map(|condition| {
                    condition.attrs_only(&["language"])?;
                    if let Some(language) = condition.attr("language") {
                        ensure!(
                            language == "https://cel.dev/spec",
                            "unsupported expression language"
                        );
                    }
                    ensure!(
                        condition.children.is_empty(),
                        "condition expression must be text"
                    );
                    Ok(condition.text.clone())
                })
                .transpose()?;
            sequence_flows.push(ProcessSequenceFlow {
                id: child.required("id")?,
                source_id: child.required("sourceRef")?,
                target_id: child.required("targetRef")?,
                condition,
                call_start_node_id,
            });
        } else {
            let node = node_from_xml(child, namespace).map_err(|error| {
                if error.downcast_ref::<XmlElementError>().is_some() {
                    error
                } else {
                    XmlElementError {
                        message: format!(
                            "invalid BPMN element {} at byte {}: {error}",
                            child.local, child.offset
                        ),
                        element_id: child.attr("id").map(str::to_string),
                        offset: child.offset,
                    }
                    .into()
                }
            })?;
            if let ProcessNodeKind::BoundaryTimer { attached_to_id, .. }
            | ProcessNodeKind::BoundaryMessage { attached_to_id, .. }
            | ProcessNodeKind::BoundaryError { attached_to_id, .. }
            | ProcessNodeKind::BoundaryEscalation { attached_to_id, .. } = &node.kind
            {
                boundary_references.push((node.id.clone(), attached_to_id.clone(), child.offset));
            }
            nodes.push(node);
        }
    }
    let node_ids: HashSet<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    for flow in &sequence_flows {
        if flow.call_start_node_id.is_some()
            && !nodes.iter().any(|node| {
                node.id == flow.target_id && matches!(node.kind, ProcessNodeKind::CallActivity(..))
            })
        {
            let offset = element
                .children
                .iter()
                .find(|child| child.attr("id") == Some(flow.id.as_str()))
                .map_or(element.offset, |child| child.offset);
            return Err(XmlElementError {
                message: format!("callStart on non-Call flow at byte {offset}"),
                element_id: Some(flow.id.clone()),
                offset,
            }
            .into());
        }
    }
    for (boundary_id, attached_to_id, offset) in boundary_references {
        if !node_ids.contains(attached_to_id.as_str()) {
            return Err(XmlElementError {
                message: format!("boundary event {boundary_id} references unknown attachment {attached_to_id} at byte {offset}"),
                element_id: Some(boundary_id), offset,
            }.into());
        }
    }
    Ok((nodes, sequence_flows))
}

fn additional_process_from_xml(
    process: &Element,
    diagrams: &[&Element],
    namespace: &str,
) -> Result<ProcessExecutableProcess> {
    process.attrs_only(&["id", "name", "isExecutable"])?;
    ensure!(
        process
            .attr("isExecutable")
            .is_none_or(|value| value == "true"),
        "non-executable process is unsupported"
    );
    process.children_only(&GRAPH_ELEMENTS)?;
    let process_id = process.required("id")?;
    let (variables, timer_timezone, work_calendar, calendar_pin) =
        process_configuration(process, &process_id)?;
    ensure!(
        process_fields(process, &process_id)? == (Vec::new(), None),
        "form fields belong to the first process of the document, not to {process_id}"
    );
    let (mut nodes, sequence_flows) = graph_from_xml(process, namespace)?;
    let owned_diagrams: Vec<_> = diagrams
        .iter()
        .copied()
        .filter(|diagram| {
            diagram
                .child(BPMNDI, "BPMNPlane")
                .ok()
                .flatten()
                .and_then(|plane| plane.attr("bpmnElement"))
                == Some(process_id.as_str())
        })
        .collect();
    ensure!(
        owned_diagrams.len() <= 1,
        "duplicate BPMN diagram for process {process_id}"
    );
    let mut modeling_ids = HashSet::new();
    let mut association_ids = HashSet::new();
    modeling_element_ids(process, &mut modeling_ids, &mut association_ids);
    let mut diagram = owned_diagrams
        .first()
        .map(|element| diagram_from_xml(element, &process_id, &modeling_ids, &association_ids))
        .transpose()?
        .unwrap_or_default();
    for node in &mut nodes {
        if let ProcessNodeKind::SubProcess { body, .. } = &mut node.kind {
            partition_body_diagram(body, &mut diagram);
        }
    }
    Ok(ProcessExecutableProcess {
        process_id,
        process_name: process.attr("name").map(str::to_string),
        nodes,
        sequence_flows,
        variables,
        diagram,
        timer_timezone,
        work_calendar,
        calendar_pin,
        modeling: body_modeling_from_xml(process, namespace)?,
    })
}

fn collaboration_from_xml(
    element: &Element,
    diagrams: &[&Element],
    namespace: &str,
) -> Result<ProcessCollaboration> {
    element.attrs_only(&["id", "name"])?;
    element.children_only(&[(BPMN, "participant"), (BPMN, "messageFlow")])?;
    let id = element.required("id")?;
    let mut participants = Vec::new();
    let mut message_flows = Vec::new();
    for child in &element.children {
        if child.is(BPMN, "participant") {
            child.attrs_only(&["id", "name", "processRef"])?;
            ensure!(
                child.children.is_empty() && child.text.trim().is_empty(),
                "participant must be empty"
            );
            let process_ref = child
                .attr("processRef")
                .map(|_| child.reference("processRef", namespace))
                .transpose()?
                .map(|process_id| ProcessCallableReference {
                    namespace_uri: namespace.to_string(),
                    process_id,
                });
            participants.push(ProcessParticipant {
                id: child.required("id")?,
                name: child.attr("name").map(str::to_string),
                process_ref,
            });
        } else {
            child.attrs_only(&["id", "sourceRef", "targetRef", "messageRef"])?;
            ensure!(
                child.children.is_empty() && child.text.trim().is_empty(),
                "messageFlow must be empty"
            );
            message_flows.push(ProcessMessageFlow {
                id: child.required("id")?,
                source_ref: child.required("sourceRef")?,
                target_ref: child.required("targetRef")?,
                message_ref: child
                    .attr("messageRef")
                    .map(|_| child.reference("messageRef", namespace))
                    .transpose()?,
            });
        }
    }
    let owned: Vec<_> = diagrams
        .iter()
        .copied()
        .filter(|diagram| {
            diagram
                .child(BPMNDI, "BPMNPlane")
                .ok()
                .flatten()
                .and_then(|plane| plane.attr("bpmnElement"))
                == Some(id.as_str())
        })
        .collect();
    ensure!(owned.len() <= 1, "duplicate collaboration diagram");
    let modeling_ids: HashSet<_> = participants.iter().map(|item| item.id.clone()).collect();
    let association_ids: HashSet<_> = message_flows.iter().map(|item| item.id.clone()).collect();
    let diagram = owned
        .first()
        .map(|diagram| diagram_from_xml(diagram, &id, &modeling_ids, &association_ids))
        .transpose()?
        .unwrap_or_default();
    Ok(ProcessCollaboration {
        id,
        name: element.attr("name").map(str::to_string),
        participants,
        message_flows,
        diagram,
    })
}

fn parse_model(xml: &str) -> Result<ProcessModel> {
    model_from_tree(parse_tree(xml)?)
}

fn model_from_tree(root: Element) -> Result<ProcessModel> {
    ensure!(
        root.is(BPMN, "definitions"),
        "BPMN root must use the BPMN model namespace"
    );
    root.attrs_only(&["id", "targetNamespace"])?;
    root.children_only(&[
        (BPMN, "process"),
        (BPMN, "collaboration"),
        (BPMNDI, "BPMNDiagram"),
        (BPMN, "message"),
        (BPMN, "error"),
        (BPMN, "escalation"),
        (BPMN, "signal"),
        (BPMN, "dataStore"),
    ])?;
    let has_declarations = root.children.iter().any(|child| {
        child.is(BPMN, "message")
            || child.is(BPMN, "error")
            || child.is(BPMN, "escalation")
            || child.is(BPMN, "signal")
            || child.is(BPMN, "dataStore")
    });
    if has_declarations {
        if root.attr("targetNamespace").is_none_or(str::is_empty) {
            return Err(XmlElementError {
                message: "BPMN declarations require explicit targetNamespace".into(),
                element_id: root.attr("id").map(str::to_string),
                offset: root.offset,
            }
            .into());
        }
    }
    let namespace = root.attr("targetNamespace").unwrap_or(TF);
    let mut messages = Vec::new();
    let mut errors = Vec::new();
    let mut escalations = Vec::new();
    let mut signals = Vec::new();
    let mut data_stores = Vec::new();
    for child in &root.children {
        if child.is(BPMN, "message") {
            child.attrs_only(&["id", "name"])?;
            ensure!(
                child.children.is_empty() && child.text.trim().is_empty(),
                "message declaration must be empty"
            );
            messages.push(ProcessMessageDeclaration {
                message_id: child.required("id")?,
                name: child.required("name")?,
            });
        } else if child.is(BPMN, "error") {
            child.attrs_only(&["id", "name", "errorCode"])?;
            ensure!(
                child.children.is_empty() && child.text.trim().is_empty(),
                "error declaration must be empty"
            );
            errors.push(ProcessErrorDeclaration {
                error_id: child.required("id")?,
                name: child.required("name")?,
                error_code: child.required("errorCode")?,
            });
        } else if child.is(BPMN, "escalation") {
            child.attrs_only(&["id", "name", "escalationCode"])?;
            ensure!(
                child.children.is_empty() && child.text.trim().is_empty(),
                "escalation declaration must be empty"
            );
            escalations.push(ProcessEscalationDeclaration {
                escalation_id: child.required("id")?,
                name: child.required("name")?,
                escalation_code: child.required("escalationCode")?,
            });
        } else if child.is(BPMN, "signal") {
            child
                .attrs_only(&["id", "name"])
                .map_err(|error| XmlElementError {
                    message: error.to_string(),
                    element_id: child.attr("id").map(str::to_string),
                    offset: child.offset,
                })?;
            if !child.children.is_empty() || !child.text.trim().is_empty() {
                let offending = child.children.first().unwrap_or(child);
                return Err(XmlElementError {
                    message: format!(
                        "signal declaration must be empty at byte {}",
                        offending.offset
                    ),
                    element_id: child.attr("id").map(str::to_string),
                    offset: offending.offset,
                }
                .into());
            }
            signals.push(ProcessSignalDeclaration {
                signal_id: child.required("id")?,
                namespace_uri: namespace.to_string(),
                name: child.required("name")?,
            });
        } else if child.is(BPMN, "dataStore") {
            child.attrs_only(&["id", "name", "capacity", "isUnlimited"])
                .map_err(|error| XmlElementError {
                    message: error.to_string(),
                    element_id: child.attr("id").map(str::to_string),
                    offset: child.offset,
                })?;
            if !child.children.is_empty() || !child.text.trim().is_empty() {
                let offending = child.children.first().unwrap_or(child);
                return Err(XmlElementError {
                    message: format!("unsupported dataStore content at byte {}", offending.offset),
                    element_id: child.attr("id").map(str::to_string),
                    offset: offending.offset,
                }.into());
            }
            let capacity = child.attr("capacity").map(|value| value.parse::<i64>()
                .ok().filter(|capacity| (0..=MAX_DATA_STORE_CAPACITY).contains(capacity))
                .ok_or_else(|| XmlElementError {
                    message: format!("invalid dataStore capacity at byte {}", child.offset),
                    element_id: child.attr("id").map(str::to_string),
                    offset: child.offset,
                })).transpose()?;
            let is_unlimited = child.attr("isUnlimited").map(|value| match value {
                "true" | "1" => Ok(true),
                "false" | "0" => Ok(false),
                _ => Err(XmlElementError {
                    message: format!("invalid dataStore isUnlimited at byte {}", child.offset),
                    element_id: child.attr("id").map(str::to_string),
                    offset: child.offset,
                }),
            }).transpose()?;
            data_stores.push(ProcessDataStore {
                id: child.required("id")?,
                name: child.attr("name").map(str::to_string),
                capacity,
                is_unlimited,
            });
        }
    }
    let processes: Vec<_> = root
        .children
        .iter()
        .filter(|child| child.is(BPMN, "process"))
        .collect();
    ensure!(
        (1..=16).contains(&processes.len()),
        "BPMN document requires 1..=16 executable processes"
    );
    let process = processes[0];
    process.attrs_only(&["id", "name", "isExecutable"])?;
    ensure!(
        process
            .attr("isExecutable")
            .is_none_or(|value| value == "true"),
        "non-executable process is unsupported"
    );
    process.children_only(&GRAPH_ELEMENTS)?;
    let process_id = process.required("id")?;
    let (variables, timer_timezone, work_calendar, calendar_pin) =
        process_configuration(process, &process_id)?;
    let (mut nodes, sequence_flows) = graph_from_xml(process, namespace)?;
    for node in &nodes {
        let message_ref = match &node.kind {
            ProcessNodeKind::MessageStart { message_ref, .. }
            | ProcessNodeKind::MessageCatch { message_ref, .. }
            | ProcessNodeKind::MessageThrow { message_ref, .. }
            | ProcessNodeKind::BoundaryMessage { message_ref, .. } => Some(message_ref.as_str()),
            _ => None,
        };
        let error_ref = match &node.kind {
            ProcessNodeKind::BoundaryError { error_ref, .. } => error_ref.as_deref(),
            ProcessNodeKind::ErrorEnd { error_ref } => Some(error_ref.as_str()),
            _ => None,
        };
        let escalation_ref = match &node.kind {
            ProcessNodeKind::BoundaryEscalation { escalation_ref, .. } => escalation_ref.as_deref(),
            _ => None,
        };
        let signal_ref = match &node.kind {
            ProcessNodeKind::SignalCatch { signal_ref, .. }
            | ProcessNodeKind::SignalThrow { signal_ref, .. } => Some(signal_ref.as_str()),
            _ => None,
        };
        if message_ref.is_some_and(|reference| {
            !messages
                .iter()
                .any(|declaration| declaration.message_id == reference)
        }) || error_ref.is_some_and(|reference| {
            !errors
                .iter()
                .any(|declaration| declaration.error_id == reference)
        }) || escalation_ref.is_some_and(|reference| {
            !escalations
                .iter()
                .any(|declaration| declaration.escalation_id == reference)
        }) || signal_ref.is_some_and(|reference| {
            !signals
                .iter()
                .any(|declaration| declaration.signal_id == reference)
        }) {
            let offset = process
                .children
                .iter()
                .find(|child| child.attr("id") == Some(node.id.as_str()))
                .map_or(process.offset, |child| child.offset);
            return Err(XmlElementError {
                message: format!(
                    "event {} references an unknown or wrong-type declaration at byte {offset}",
                    node.id
                ),
                element_id: Some(node.id.clone()),
                offset,
            }
            .into());
        }
    }
    if timer_timezone.is_none() {
        if let Some(node) = nodes.iter().find(|node| {
            matches!(
                &node.kind,
                ProcessNodeKind::TimerStart { .. }
                    | ProcessNodeKind::TimerCatch { .. }
                    | ProcessNodeKind::BoundaryTimer { .. }
            )
        }) {
            let offset = process
                .children
                .iter()
                .find(|child| child.attr("id") == Some(node.id.as_str()))
                .map_or(process.offset, |child| child.offset);
            return Err(XmlElementError {
                message: format!("timed process requires timerTimezone at byte {offset}"),
                element_id: Some(node.id.clone()),
                offset,
            }
            .into());
        }
    }
    let diagrams: Vec<_> = root
        .children
        .iter()
        .filter(|child| child.is(BPMNDI, "BPMNDiagram"))
        .collect();
    let primary_diagrams: Vec<_> = diagrams
        .iter()
        .copied()
        .filter(|diagram| {
            diagram
                .child(BPMNDI, "BPMNPlane")
                .ok()
                .flatten()
                .and_then(|plane| plane.attr("bpmnElement"))
                == Some(process_id.as_str())
        })
        .collect();
    ensure!(
        primary_diagrams.len() <= 1,
        "duplicate BPMN diagram for primary process"
    );
    let mut modeling_ids = HashSet::new();
    let mut association_ids = HashSet::new();
    modeling_element_ids(process, &mut modeling_ids, &mut association_ids);
    let mut diagram = primary_diagrams
        .first()
        .map(|element| diagram_from_xml(element, &process_id, &modeling_ids, &association_ids))
        .transpose()?
        .unwrap_or_default();
    for node in &mut nodes {
        if let ProcessNodeKind::SubProcess { body, .. } = &mut node.kind {
            partition_body_diagram(body, &mut diagram);
        }
    }
    let (fields, application) = process_fields(process, &process_id)?;
    let mut model = ProcessModel {
        schema_version: 1,
        process_id,
        nodes,
        sequence_flows,
        variables,
        diagram,
        timer_timezone,
        work_calendar,
        calendar_pin,
        messages,
        errors,
        target_namespace: (namespace != TF || !signals.is_empty()).then(|| namespace.to_string()),
        escalations,
        signals,
        process_name: process.attr("name").map(str::to_string),
        additional_processes: Vec::new(),
        modeling: body_modeling_from_xml(process, namespace)?,
        collaboration: None,
        data_stores,
        fields,
        application,
        field_rule: Default::default(),
    };
    for process in processes.iter().skip(1) {
        model
            .additional_processes
            .push(additional_process_from_xml(process, &diagrams, namespace)?);
    }
    if let Some(collaboration) = root.child(BPMN, "collaboration")? {
        model.collaboration = Some(collaboration_from_xml(collaboration, &diagrams, namespace)?);
    }
    for diagram in &diagrams {
        let plane = diagram
            .child(BPMNDI, "BPMNPlane")?
            .context("BPMN diagram requires one plane")?;
        let target = plane.required("bpmnElement")?;
        ensure!(
            processes
                .iter()
                .any(|process| process.attr("id") == Some(target.as_str()))
                || model
                    .collaboration
                    .as_ref()
                    .is_some_and(|collaboration| collaboration.id == target),
            "BPMN diagram references an unknown process: {target}"
        );
    }
    let store_ids: HashSet<_> = model.data_stores.iter().map(|store| store.id.as_str()).collect();
    let mut pending = vec![&root];
    while let Some(element) = pending.pop() {
        if element.is(BPMN, "dataStoreReference") {
            let target = element.reference("dataStoreRef", namespace)?;
            if !store_ids.contains(target.as_str()) {
                return Err(XmlElementError {
                    message: format!("data store reference points outside this document at byte {}", element.offset),
                    element_id: element.attr("id").map(str::to_string),
                    offset: element.offset,
                }.into());
            }
        }
        pending.extend(&element.children);
    }
    validate_interchange_model(&model).map_err(|error| {
        if let Some(profile) = error.downcast_ref::<EventGatewayProfileError>() {
            let offset = root
                .find_id(&profile.node_id)
                .map_or(process.offset, |element| element.offset);
            let context = XmlElementError {
                message: profile.reason.clone(),
                element_id: Some(profile.node_id.clone()),
                offset,
            };
            error.context(context)
        } else if let Some(path) = error.downcast_ref::<EscalationPathError>() {
            let element_id = path
                .flow_id
                .as_ref()
                .or(path.node_id.as_ref())
                .unwrap_or(&path.boundary_id);
            let offset = root
                .find_id(element_id)
                .map_or(process.offset, |element| element.offset);
            let context = XmlElementError {
                message: error.to_string(),
                element_id: Some(element_id.clone()),
                offset,
            };
            error.context(context)
        } else {
            XmlElementError {
                message: error.to_string(),
                element_id: Some(model.process_id.clone()),
                offset: process.offset,
            }
            .into()
        }
    })?;
    Ok(model)
}

pub fn import_xml(xml: &str) -> (Option<ProcessModel>, Vec<ProcessDiagnostic>) {
    match parse_model(xml) {
        Ok(model) => (Some(model), Vec::new()),
        Err(error) => {
            let element = error.downcast_ref::<XmlElementError>();
            let path = error.downcast_ref::<EscalationPathError>();
            (
                None,
                vec![ProcessDiagnostic {
                    code: if path.is_some() {
                        "ESCALATION_IMMEDIATE_PATH_UNSUPPORTED"
                    } else {
                        "UNSUPPORTED_OR_INVALID_BPMN"
                    }
                    .into(),
                    message: error.to_string(),
                    element_id: element.and_then(|element| element.element_id.clone()),
                    offset: element.map(|element| element.offset),
                    fatal: true,
                    boundary_id: path.map(|path| path.boundary_id.clone()),
                    flow_id: path.and_then(|path| path.flow_id.clone()),
                    node_id: path.and_then(|path| path.node_id.clone()),
                    reason: path.map(|path| path.reason),
                    severity: None,
                    element_name: None,
                }],
            )
        }
    }
}

/// The import entry the dispatcher serves: a document that declares the
/// Camunda namespace goes through the tolerant reader, every other document
/// through the strict one, whose result is returned unchanged.
pub fn import_document(
    xml: &str,
    resolve_login: &dyn Fn(&str) -> Option<String>,
) -> CamundaImport {
    if declares_camunda_namespace(xml) {
        return import_camunda_xml_resolving(xml, resolve_login);
    }
    let (model, diagnostics) = import_xml(xml);
    CamundaImport { model, diagnostics, translations: Vec::new() }
}

fn verification_failure(service: &Element) -> Result<VerificationOnFailure> {
    match service.attr("onFailure").unwrap_or("error") {
        "error" => Ok(VerificationOnFailure::Error),
        "needs_human" => Ok(VerificationOnFailure::NeedsHuman),
        other => bail!(
            "unsupported verification failure handling {other} at byte {}",
            service.offset
        ),
    }
}

/// `<tentaflow:retry attempts delaySeconds [backoff factorPercent maxDelaySeconds]/>`;
/// the limits are the model's, checked when the model is validated.
fn retry_policy_from_xml(element: &Element) -> Result<ProcessRetryPolicy> {
    element.attrs_only(&["attempts", "delaySeconds", "backoff", "factorPercent", "maxDelaySeconds"])?;
    ensure!(element.children.is_empty() && element.text.trim().is_empty(),
        "retry policy must be empty");
    let number = |name: &str| -> Result<u32> {
        element.required(name)?.parse().with_context(|| format!("invalid retry {name}"))
    };
    let backoff = match element.attr("backoff").unwrap_or("fixed") {
        "fixed" => {
            ensure!(element.attr("factorPercent").is_none() && element.attr("maxDelaySeconds").is_none(),
                "only exponential retry can have a factor or a delay cap");
            ProcessRetryBackoff::Fixed
        }
        "exponential" => ProcessRetryBackoff::Exponential {
            factor_percent: number("factorPercent")?,
            max_delay_seconds: number("maxDelaySeconds")?,
        },
        other => bail!("unsupported retry backoff {other} at byte {}", element.offset),
    };
    Ok(ProcessRetryPolicy {
        max_attempts: number("attempts")?.try_into().context("invalid retry attempts")?,
        delay_seconds: number("delaySeconds")?,
        backoff,
    })
}

fn retry_policy_xml(policy: &ProcessRetryPolicy) -> String {
    let backoff = match &policy.backoff {
        ProcessRetryBackoff::Fixed => " backoff=\"fixed\"".to_owned(),
        ProcessRetryBackoff::Exponential { factor_percent, max_delay_seconds } => format!(
            " backoff=\"exponential\" factorPercent=\"{factor_percent}\" maxDelaySeconds=\"{max_delay_seconds}\""
        ),
    };
    format!("<tentaflow:retry attempts=\"{}\" delaySeconds=\"{}\"{backoff}/>",
        policy.max_attempts, policy.delay_seconds)
}

fn failure_text(on_failure: VerificationOnFailure) -> &'static str {
    match on_failure {
        VerificationOnFailure::Error => "error",
        VerificationOnFailure::NeedsHuman => "needs_human",
    }
}

fn escaped(text: &str) -> String {
    quick_xml::escape::escape(text).replace('\r', "&#13;")
}

fn generated_xml_id(preferred: &str, used: &mut HashSet<String>) -> String {
    let mut candidate = preferred.to_string();
    let mut suffix = 2;
    while !used.insert(candidate.clone()) {
        candidate = format!("{preferred}_{suffix}");
        suffix += 1;
    }
    candidate
}

fn collect_diagram<'a>(
    nodes: &'a [ProcessNode],
    diagram: &'a ProcessDiagram,
    shapes: &mut Vec<&'a ProcessShape>,
    edges: &mut Vec<&'a ProcessEdgeDiagram>,
    modeling_shapes: &mut Vec<&'a ProcessModelingShape>,
    modeling_edges: &mut Vec<&'a ProcessModelingEdge>,
    used_ids: &mut HashSet<String>,
) {
    used_ids.extend(nodes.iter().map(|node| node.id.clone()));
    shapes.extend(&diagram.shapes);
    edges.extend(&diagram.edges);
    modeling_shapes.extend(&diagram.modeling_shapes);
    modeling_edges.extend(&diagram.modeling_edges);
    used_ids.extend(
        diagram
            .modeling_shapes
            .iter()
            .flat_map(|shape| [shape.di_id.clone(), shape.element_id.clone()]),
    );
    used_ids.extend(
        diagram
            .modeling_edges
            .iter()
            .flat_map(|edge| [edge.di_id.clone(), edge.element_id.clone()]),
    );
    for node in nodes {
        if let ProcessNodeKind::SubProcess { body, .. } = &node.kind {
            used_ids.extend(body.sequence_flows.iter().map(|flow| flow.id.clone()));
            collect_diagram(
                &body.nodes,
                &body.diagram,
                shapes,
                edges,
                modeling_shapes,
                modeling_edges,
                used_ids,
            );
        }
    }
}

fn write_process_diagram(
    xml: &mut String,
    process_id: &str,
    shapes: &[&ProcessShape],
    edges: &[&ProcessEdgeDiagram],
    modeling_shapes: &[&ProcessModelingShape],
    modeling_edges: &[&ProcessModelingEdge],
    subprocess_ids: &HashSet<&str>,
    used_ids: &mut HashSet<String>,
) {
    if shapes.is_empty()
        && edges.is_empty()
        && modeling_shapes.is_empty()
        && modeling_edges.is_empty()
    {
        return;
    }
    let diagram_id = generated_xml_id("Diagram_1", used_ids);
    let plane_id = generated_xml_id("Plane_1", used_ids);
    xml.push_str(&format!(
        "<bpmndi:BPMNDiagram id=\"{}\"><bpmndi:BPMNPlane id=\"{}\" bpmnElement=\"{}\">",
        escaped(&diagram_id),
        escaped(&plane_id),
        escaped(process_id)
    ));
    for shape in shapes {
        let shape_id = generated_xml_id(&format!("DI_{}", shape.element_id), used_ids);
        let collapsed = if subprocess_ids.contains(shape.element_id.as_str()) {
            " isExpanded=\"false\""
        } else {
            ""
        };
        xml.push_str(&format!("<bpmndi:BPMNShape id=\"{}\" bpmnElement=\"{}\"{collapsed}><dc:Bounds x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></bpmndi:BPMNShape>",
            escaped(&shape_id), escaped(&shape.element_id), shape.x, shape.y, shape.width, shape.height));
    }
    for shape in modeling_shapes {
        xml.push_str(&format!("<bpmndi:BPMNShape id=\"{}\" bpmnElement=\"{}\"><dc:Bounds x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></bpmndi:BPMNShape>",
            escaped(&shape.di_id), escaped(&shape.element_id), shape.x, shape.y, shape.width, shape.height));
    }
    for edge in edges {
        let edge_id = generated_xml_id(&format!("DI_{}", edge.sequence_flow_id), used_ids);
        xml.push_str(&format!(
            "<bpmndi:BPMNEdge id=\"{}\" bpmnElement=\"{}\">",
            escaped(&edge_id),
            escaped(&edge.sequence_flow_id)
        ));
        for point in &edge.waypoints {
            xml.push_str(&format!(
                "<di:waypoint x=\"{}\" y=\"{}\"/>",
                point.x, point.y
            ));
        }
        xml.push_str("</bpmndi:BPMNEdge>");
    }
    for edge in modeling_edges {
        xml.push_str(&format!(
            "<bpmndi:BPMNEdge id=\"{}\" bpmnElement=\"{}\">",
            escaped(&edge.di_id),
            escaped(&edge.element_id)
        ));
        for point in &edge.waypoints {
            xml.push_str(&format!(
                "<di:waypoint x=\"{}\" y=\"{}\"/>",
                point.x, point.y
            ));
        }
        xml.push_str("</bpmndi:BPMNEdge>");
    }
    xml.push_str("</bpmndi:BPMNPlane></bpmndi:BPMNDiagram>");
}

fn write_repeat_xml(
    xml: &mut String,
    node: &ProcessNode,
    used_ids: &mut HashSet<String>,
) -> Result<()> {
    let collection_ids = if matches!(node.repeat.as_ref(), Some(ProcessRepeatSpec::MultiInstance {
        input: ProcessMultiInstanceInput::CollectionExpression { .. }, ..
    })) {
        Some((
            generated_xml_id(&format!("{}_Collection", node.id), used_ids),
            generated_xml_id(&format!("{}_Item", node.id), used_ids),
        ))
    } else {
        None
    };
    if let Some(io) = &node.activity_io {
        xml.push_str("<bpmn:ioSpecification>");
        if let Some(coordinator) = &io.coordinator_output {
            xml.push_str(&format!(
                "<bpmn:extensionElements><tentaflow:coordinatorOutput outputSetId=\"{}\">",
                escaped(&coordinator.output_set_id)
            ));
            for output in &coordinator.data_outputs {
                xml.push_str(&format!("<tentaflow:dataOutput id=\"{}\"", escaped(&output.id)));
                if let Some(name) = &output.name {
                    xml.push_str(&format!(" name=\"{}\"", escaped(name)));
                }
                xml.push_str(&format!("><tentaflow:valueExpression language=\"https://cel.dev/spec\">{}</tentaflow:valueExpression></tentaflow:dataOutput>",
                    escaped(&output.value_expression)));
            }
            xml.push_str("<tentaflow:outputSet>");
            for reference in &coordinator.output_set {
                xml.push_str(&format!("<tentaflow:dataOutputRef>{}</tentaflow:dataOutputRef>",
                    escaped(reference)));
            }
            xml.push_str("</tentaflow:outputSet>");
            for association in &coordinator.output_associations {
                xml.push_str(&format!("<tentaflow:outputAssociation id=\"{}\" sourceOutputId=\"{}\" targetObjectRefId=\"{}\"/>",
                    escaped(&association.id), escaped(&association.source_output_id),
                    escaped(&association.target_object_ref_id)));
            }
            xml.push_str("</tentaflow:coordinatorOutput></bpmn:extensionElements>");
        }
        if let Some((data_id, _)) = &collection_ids {
            xml.push_str(&format!("<bpmn:dataInput id=\"{}\" isCollection=\"true\"/>",
                escaped(data_id)));
        }
        for input in &io.data_inputs {
            xml.push_str(&format!("<bpmn:dataInput id=\"{}\"", escaped(&input.id)));
            if let Some(name) = &input.name {
                xml.push_str(&format!(" name=\"{}\"", escaped(name)));
            }
            xml.push_str("/>");
        }
        for output in &io.data_outputs {
            xml.push_str(&format!("<bpmn:dataOutput id=\"{}\"", escaped(&output.id)));
            if let Some(name) = &output.name {
                xml.push_str(&format!(" name=\"{}\"", escaped(name)));
            }
            xml.push_str(&format!("><bpmn:extensionElements><tentaflow:valueExpression language=\"https://cel.dev/spec\">{}</tentaflow:valueExpression></bpmn:extensionElements></bpmn:dataOutput>",
                escaped(&output.value_expression)));
        }
        xml.push_str(&format!(
            "<bpmn:inputSet id=\"{}\">",
            escaped(&io.input_set_id)
        ));
        if let Some((data_id, _)) = &collection_ids {
            xml.push_str(&format!("<bpmn:dataInputRefs>{}</bpmn:dataInputRefs>",
                escaped(data_id)));
        }
        for input in &io.input_set {
            xml.push_str(&format!(
                "<bpmn:dataInputRefs>{}</bpmn:dataInputRefs>",
                escaped(input)
            ));
        }
        xml.push_str("</bpmn:inputSet>");
        xml.push_str(&format!(
            "<bpmn:outputSet id=\"{}\">",
            escaped(&io.output_set_id)
        ));
        for output in &io.output_set {
            xml.push_str(&format!(
                "<bpmn:dataOutputRefs>{}</bpmn:dataOutputRefs>",
                escaped(output)
            ));
        }
        xml.push_str("</bpmn:outputSet></bpmn:ioSpecification>");
        for association in &io.input_associations {
            match association {
                ProcessInputAssociation::DirectRef {
                    id,
                    source_object_ref_id,
                    target_input_id,
                } => {
                    xml.push_str(&format!("<bpmn:dataInputAssociation id=\"{}\"><bpmn:sourceRef>{}</bpmn:sourceRef><bpmn:targetRef>{}</bpmn:targetRef></bpmn:dataInputAssociation>",
                        escaped(id), escaped(source_object_ref_id), escaped(target_input_id)));
                }
                ProcessInputAssociation::CelAssignment {
                    id,
                    from_expression,
                    target_input_id,
                } => {
                    xml.push_str(&format!("<bpmn:dataInputAssociation id=\"{}\"><bpmn:targetRef>{}</bpmn:targetRef><bpmn:assignment><bpmn:from xsi:type=\"bpmn:tFormalExpression\" language=\"https://cel.dev/spec\">{}</bpmn:from><bpmn:to>{}</bpmn:to></bpmn:assignment></bpmn:dataInputAssociation>",
                        escaped(id), escaped(target_input_id), escaped(from_expression),
                        escaped(target_input_id)));
                }
            }
        }
        if let (Some((data_id, _)), Some(ProcessRepeatSpec::MultiInstance {
            input: ProcessMultiInstanceInput::CollectionExpression { expression }, ..
        })) = (&collection_ids, node.repeat.as_ref()) {
            xml.push_str(&format!("<bpmn:dataInputAssociation><bpmn:targetRef>{}</bpmn:targetRef><bpmn:assignment><bpmn:from xsi:type=\"bpmn:tFormalExpression\" language=\"https://cel.dev/spec\">{}</bpmn:from><bpmn:to>{}</bpmn:to></bpmn:assignment></bpmn:dataInputAssociation>",
                escaped(data_id), escaped(expression), escaped(data_id)));
        }
        for association in &io.output_associations {
            xml.push_str(&format!("<bpmn:dataOutputAssociation id=\"{}\"><bpmn:sourceRef>{}</bpmn:sourceRef><bpmn:targetRef>{}</bpmn:targetRef></bpmn:dataOutputAssociation>",
                escaped(&association.id), escaped(&association.source_output_id),
                escaped(&association.target_object_ref_id)));
        }
    }
    let Some(repeat) = &node.repeat else {
        return Ok(());
    };
    match repeat {
        ProcessRepeatSpec::MultiInstance { mode, input, .. } => {
            let sequential = matches!(mode, ProcessMultiInstanceMode::Sequential);
            if let ProcessMultiInstanceInput::CollectionExpression { expression } = input {
                let (data_id, item_id) = collection_ids.as_ref()
                    .context("collection repeat requires generated IO IDs")?;
                if node.activity_io.is_none() {
                    xml.push_str(&format!("<bpmn:ioSpecification><bpmn:dataInput id=\"{}\" isCollection=\"true\"/><bpmn:inputSet><bpmn:dataInputRefs>{}</bpmn:dataInputRefs></bpmn:inputSet><bpmn:outputSet/></bpmn:ioSpecification>",
                        escaped(data_id), escaped(data_id)));
                }
                if node.activity_io.is_none() {
                    xml.push_str(&format!("<bpmn:dataInputAssociation><bpmn:targetRef>{}</bpmn:targetRef><bpmn:assignment><bpmn:from xsi:type=\"bpmn:tFormalExpression\" language=\"https://cel.dev/spec\">{}</bpmn:from><bpmn:to>{}</bpmn:to></bpmn:assignment></bpmn:dataInputAssociation>",
                        escaped(data_id), escaped(expression), escaped(data_id)));
                }
                xml.push_str(&format!("<bpmn:multiInstanceLoopCharacteristics isSequential=\"{sequential}\"><bpmn:loopDataInputRef>tns:{}</bpmn:loopDataInputRef><bpmn:inputDataItem id=\"{}\"/></bpmn:multiInstanceLoopCharacteristics>",
                    escaped(data_id), escaped(item_id)));
            } else if let ProcessMultiInstanceInput::Cardinality { count } = input {
                xml.push_str(&format!("<bpmn:multiInstanceLoopCharacteristics isSequential=\"{sequential}\"><bpmn:loopCardinality xsi:type=\"bpmn:tFormalExpression\" language=\"https://cel.dev/spec\">{count}</bpmn:loopCardinality></bpmn:multiInstanceLoopCharacteristics>"));
            }
        }
        ProcessRepeatSpec::StructuredLoop {
            condition,
            test_before,
            max_iterations,
            ..
        } => {
            xml.push_str(&format!("<bpmn:standardLoopCharacteristics testBefore=\"{test_before}\" loopMaximum=\"{max_iterations}\"><bpmn:loopCondition xsi:type=\"bpmn:tFormalExpression\" language=\"https://cel.dev/spec\">{}</bpmn:loopCondition></bpmn:standardLoopCharacteristics>", escaped(condition)));
        }
    }
    Ok(())
}

fn write_lane_set(xml: &mut String, set: &ProcessLaneSet, child: bool) {
    let tag = if child { "childLaneSet" } else { "laneSet" };
    xml.push_str(&format!("<bpmn:{tag} id=\"{}\">", escaped(&set.id)));
    for lane in &set.lanes {
        xml.push_str(&format!("<bpmn:lane id=\"{}\"", escaped(&lane.id)));
        if let Some(name) = &lane.name {
            xml.push_str(&format!(" name=\"{}\"", escaped(name)));
        }
        xml.push('>');
        for reference in &lane.flow_node_refs {
            xml.push_str(&format!(
                "<bpmn:flowNodeRef>{}</bpmn:flowNodeRef>",
                escaped(reference)
            ));
        }
        for nested in &lane.child_lane_sets {
            write_lane_set(xml, nested, true);
        }
        xml.push_str("</bpmn:lane>");
    }
    xml.push_str(&format!("</bpmn:{tag}>"));
}

fn write_graph(
    xml: &mut String,
    nodes: &[ProcessNode],
    flows: &[ProcessSequenceFlow],
    modeling: Option<&ProcessBodyModeling>,
    call_prefixes: &BTreeMap<String, String>,
    used_ids: &mut HashSet<String>,
) -> Result<()> {
    if let Some(modeling) = modeling {
        for set in &modeling.lane_sets {
            write_lane_set(xml, set, false);
        }
        for object in &modeling.data_objects {
            xml.push_str(&format!("<bpmn:dataObject id=\"{}\"", escaped(&object.id)));
            if let Some(name) = &object.name {
                xml.push_str(&format!(" name=\"{}\"", escaped(name)));
            }
            xml.push_str("/>");
        }
        for reference in &modeling.data_object_references {
            xml.push_str(&format!(
                "<bpmn:dataObjectReference id=\"{}\"",
                escaped(&reference.id)
            ));
            if let Some(name) = &reference.name {
                xml.push_str(&format!(" name=\"{}\"", escaped(name)));
            }
            xml.push_str(&format!(
                " dataObjectRef=\"{}\"",
                escaped(&reference.data_object_ref)
            ));
            if let Some(key) = &reference.variable_binding_key {
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:variableBinding key=\"{}\"/></bpmn:extensionElements></bpmn:dataObjectReference>", escaped(key)));
            } else {
                xml.push_str("/>");
            }
        }
        for reference in &modeling.data_store_references {
            xml.push_str(&format!(
                "<bpmn:dataStoreReference id=\"{}\"",
                escaped(&reference.id)
            ));
            if let Some(name) = &reference.name {
                xml.push_str(&format!(" name=\"{}\"", escaped(name)));
            }
            xml.push_str(&format!(
                " dataStoreRef=\"tns:{}\"/>",
                escaped(&reference.data_store_ref)
            ));
        }
    }
    for node in nodes {
        let (tag, extra) = match &node.kind {
            ProcessNodeKind::Start => ("startEvent", String::new()),
            ProcessNodeKind::TimerStart { .. } => ("startEvent", String::new()),
            ProcessNodeKind::MessageStart { .. } => ("startEvent", String::new()),
            ProcessNodeKind::TimerCatch { .. } => ("intermediateCatchEvent", String::new()),
            ProcessNodeKind::MessageCatch { .. } => ("intermediateCatchEvent", String::new()),
            ProcessNodeKind::SignalCatch { .. } => ("intermediateCatchEvent", String::new()),
            ProcessNodeKind::LinkCatch { .. } => ("intermediateCatchEvent", String::new()),
            ProcessNodeKind::MessageThrow { .. } => ("intermediateThrowEvent", String::new()),
            ProcessNodeKind::SignalThrow { .. } => ("intermediateThrowEvent", String::new()),
            ProcessNodeKind::LinkThrow { .. } => ("intermediateThrowEvent", String::new()),
            ProcessNodeKind::BoundaryTimer { attached_to_id, cancel_activity, .. } => (
                "boundaryEvent",
                format!(" attachedToRef=\"{}\" cancelActivity=\"{}\"",
                    escaped(attached_to_id), cancel_activity),
            ),
            ProcessNodeKind::BoundaryMessage { attached_to_id, cancel_activity, .. } => (
                "boundaryEvent",
                format!(" attachedToRef=\"{}\" cancelActivity=\"{}\"", escaped(attached_to_id), cancel_activity),
            ),
            ProcessNodeKind::BoundaryError { attached_to_id, .. } => (
                "boundaryEvent",
                format!(" attachedToRef=\"{}\" cancelActivity=\"true\"", escaped(attached_to_id)),
            ),
            ProcessNodeKind::BoundaryEscalation { attached_to_id, cancel_activity, .. } => (
                "boundaryEvent",
                format!(" attachedToRef=\"{}\" cancelActivity=\"{}\"", escaped(attached_to_id), cancel_activity),
            ),
            ProcessNodeKind::End => ("endEvent", String::new()),
            ProcessNodeKind::ErrorEnd { .. } => ("endEvent", String::new()),
            ProcessNodeKind::TerminateEnd => ("endEvent", String::new()),
            ProcessNodeKind::ParallelGateway => ("parallelGateway", String::new()),
            ProcessNodeKind::EventBasedGateway => (
                "eventBasedGateway", " gatewayDirection=\"Diverging\" eventGatewayType=\"Exclusive\" instantiate=\"false\"".into()),
            ProcessNodeKind::ExclusiveGateway { default_flow_id } => (
                "exclusiveGateway",
                default_flow_id
                    .as_ref()
                    .map(|id| format!(" default=\"{}\"", escaped(id)))
                    .unwrap_or_default(),
            ),
            ProcessNodeKind::InclusiveGateway { default_flow_id } => (
                "inclusiveGateway",
                default_flow_id
                    .as_ref()
                    .map(|id| format!(" default=\"{}\"", escaped(id)))
                    .unwrap_or_default(),
            ),
            ProcessNodeKind::UserTask { .. } => ("userTask", String::new()),
            ProcessNodeKind::ServiceTask { .. } => ("serviceTask", String::new()),
            ProcessNodeKind::ScriptTask { .. } => ("scriptTask", " scriptFormat=\"application/vnd.tentaflow.cel\"".into()),
            ProcessNodeKind::ManualTask { .. } => ("manualTask", String::new()),
            ProcessNodeKind::SendTask { message_ref, .. } => ("sendTask",
                format!(" messageRef=\"tns:{}\" implementation=\"##unspecified\"", escaped(message_ref))),
            ProcessNodeKind::ReceiveTask { message_ref, .. } => ("receiveTask",
                format!(" messageRef=\"tns:{}\" implementation=\"##unspecified\" instantiate=\"false\"", escaped(message_ref))),
            ProcessNodeKind::SubProcess { .. } => ("subProcess", String::new()),
            ProcessNodeKind::CallActivity(call) => {
                let called_element = match &call.target {
                    ProcessCallTarget::PublishedBody { called_element, .. }
                    | ProcessCallTarget::LocalBody { called_element } => called_element,
                };
                let prefix = call_prefixes.get(&called_element.namespace_uri)
                    .context("validated call namespace lacks XML prefix")?;
                ("callActivity", format!(" calledElement=\"{prefix}:{}\"",
                    escaped(&called_element.process_id)))
            }
        };
        xml.push_str(&format!(
            "<bpmn:{tag} id=\"{}\" name=\"{}\"{extra}",
            escaped(&node.id),
            escaped(&node.name)
        ));
        match &node.kind {
            ProcessNodeKind::LinkThrow { definition }
            | ProcessNodeKind::LinkCatch { definition } => {
                xml.push_str(&format!(
                    "><bpmn:linkEventDefinition id=\"{}\" name=\"{}\"",
                    escaped(&definition.id),
                    escaped(&definition.name)
                ));
                if definition.source_refs.is_empty() && definition.target_ref.is_none() {
                    xml.push_str("/>");
                } else {
                    xml.push('>');
                    for source in &definition.source_refs {
                        xml.push_str(&format!(
                            "<bpmn:source>tns:{}</bpmn:source>",
                            escaped(source)
                        ));
                    }
                    if let Some(target) = &definition.target_ref {
                        xml.push_str(&format!(
                            "<bpmn:target>tns:{}</bpmn:target>",
                            escaped(target)
                        ));
                    }
                    xml.push_str("</bpmn:linkEventDefinition>");
                }
                xml.push_str(&format!("</bpmn:{tag}>"));
            }
            ProcessNodeKind::TimerStart { timer }
            | ProcessNodeKind::TimerCatch { timer }
            | ProcessNodeKind::BoundaryTimer { timer, .. } => {
                let rule = match timer {
                    ProcessTimerSpec::Date { at } => format!("<bpmn:timeDate>{}</bpmn:timeDate>", escaped(at)),
                    ProcessTimerSpec::Duration { seconds } => format!("<bpmn:timeDuration>PT{seconds}S</bpmn:timeDuration>"),
                    ProcessTimerSpec::Cycle { seconds, total_firings } => format!(
                        "<bpmn:timeCycle>R{}/PT{seconds}S</bpmn:timeCycle>",
                        total_firings.map(|count| count.to_string()).unwrap_or_default()
                    ),
                    ProcessTimerSpec::Daily { hour, minute, total_firings } => format!(
                        "<bpmn:extensionElements><tentaflow:dailyTimer hour=\"{hour}\" minute=\"{minute}\"{} /></bpmn:extensionElements>",
                        total_firings.map(|count| format!(" totalFirings=\"{count}\"")).unwrap_or_default()
                    ),
                    ProcessTimerSpec::WorkingDuration { seconds } => format!(
                        "<bpmn:extensionElements><tentaflow:workingDuration seconds=\"{seconds}\" /></bpmn:extensionElements>"
                    ),
                };
                xml.push_str(&format!(
                    "><bpmn:timerEventDefinition>{rule}</bpmn:timerEventDefinition></bpmn:{tag}>"
                ));
            }
            ProcessNodeKind::MessageStart {
                message_ref,
                output_mapping,
            } => {
                let config = serde_json::json!({ "output_mapping": output_mapping });
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:message>{}</tentaflow:message></bpmn:extensionElements><bpmn:messageEventDefinition messageRef=\"tns:{}\"/></bpmn:{tag}>",
                    escaped(&serde_json::to_string(&config)?), escaped(message_ref)));
            }
            ProcessNodeKind::MessageCatch {
                message_ref,
                correlation_expression,
                output_mapping,
            }
            | ProcessNodeKind::BoundaryMessage {
                message_ref,
                correlation_expression,
                output_mapping,
                ..
            } => {
                let config = serde_json::json!({ "correlation_expression": correlation_expression, "output_mapping": output_mapping });
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:message>{}</tentaflow:message></bpmn:extensionElements><bpmn:messageEventDefinition messageRef=\"tns:{}\"/></bpmn:{tag}>",
                    escaped(&serde_json::to_string(&config)?), escaped(message_ref)));
            }
            ProcessNodeKind::MessageThrow {
                message_ref,
                target,
                correlation_expression,
                payload_expression,
                ttl_seconds,
            } => {
                let config = serde_json::json!({ "target": target, "correlation_expression": correlation_expression,
                    "payload_expression": payload_expression, "ttl_seconds": ttl_seconds });
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:message>{}</tentaflow:message></bpmn:extensionElements><bpmn:messageEventDefinition messageRef=\"tns:{}\"/></bpmn:{tag}>",
                    escaped(&serde_json::to_string(&config)?), escaped(message_ref)));
            }
            ProcessNodeKind::SignalCatch {
                signal_ref,
                output_mapping,
            } => {
                let config = serde_json::json!({ "output_mapping": output_mapping });
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:signalCatch>{}</tentaflow:signalCatch></bpmn:extensionElements><bpmn:signalEventDefinition signalRef=\"tns:{}\"/></bpmn:{tag}>",
                    escaped(&serde_json::to_string(&config)?), escaped(signal_ref)));
            }
            ProcessNodeKind::SignalThrow {
                signal_ref,
                payload_expression,
                ttl_seconds,
            } => {
                let config = serde_json::json!({ "payload_expression": payload_expression, "ttl_seconds": ttl_seconds });
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:signalThrow>{}</tentaflow:signalThrow></bpmn:extensionElements><bpmn:signalEventDefinition signalRef=\"tns:{}\"/></bpmn:{tag}>",
                    escaped(&serde_json::to_string(&config)?), escaped(signal_ref)));
            }
            ProcessNodeKind::BoundaryError {
                error_ref,
                output_mapping,
                ..
            } => {
                let reference = error_ref
                    .as_ref()
                    .map(|id| format!(" errorRef=\"tns:{}\"", escaped(id)))
                    .unwrap_or_default();
                xml.push('>');
                if !output_mapping.is_empty() {
                    xml.push_str(&format!("<bpmn:extensionElements><tentaflow:outputMapping>{}</tentaflow:outputMapping></bpmn:extensionElements>",
                        escaped(&serde_json::to_string(output_mapping)?)));
                }
                xml.push_str(&format!("<bpmn:errorEventDefinition{reference}/>"));
                xml.push_str(&format!("</bpmn:{tag}>"));
            }
            ProcessNodeKind::BoundaryEscalation {
                escalation_ref,
                output_mapping,
                ..
            } => {
                let reference = escalation_ref
                    .as_ref()
                    .map(|id| format!(" escalationRef=\"tns:{}\"", escaped(id)))
                    .unwrap_or_default();
                xml.push('>');
                if !output_mapping.is_empty() {
                    xml.push_str(&format!("<bpmn:extensionElements><tentaflow:outputMapping>{}</tentaflow:outputMapping></bpmn:extensionElements>",
                        escaped(&serde_json::to_string(output_mapping)?)));
                }
                xml.push_str(&format!("<bpmn:escalationEventDefinition{reference}/>"));
                xml.push_str(&format!("</bpmn:{tag}>"));
            }
            ProcessNodeKind::ErrorEnd { error_ref } => {
                xml.push_str(&format!(
                    "><bpmn:errorEventDefinition errorRef=\"tns:{}\"/></bpmn:{tag}>",
                    escaped(error_ref)
                ));
            }
            ProcessNodeKind::TerminateEnd => {
                xml.push_str(&format!("><bpmn:terminateEventDefinition/></bpmn:{tag}>"));
            }
            ProcessNodeKind::UserTask {
                assignee_user_id,
                output_mapping,
                work,
            } => {
                let has_user = assignee_user_id.is_some() || !output_mapping.is_empty() || work.is_some();
                if !has_user
                    && node.repeat.is_none()
                    && node.activity_io.is_none()
                {
                    xml.push_str("/>");
                } else {
                    xml.push_str("><bpmn:extensionElements>");
                    if has_user {
                        xml.push_str("<tentaflow:user");
                        if let Some(id) = assignee_user_id {
                            xml.push_str(&format!(" assigneeUserId=\"{}\"", escaped(id)));
                        }
                        xml.push('>');
                        if !output_mapping.is_empty() {
                            xml.push_str(&format!(
                                "<tentaflow:outputMapping>{}</tentaflow:outputMapping>",
                                escaped(&serde_json::to_string(output_mapping)?)
                            ));
                        }
                        if let Some(work) = work {
                            xml.push_str(&format!(
                                "<tentaflow:work>{}</tentaflow:work>",
                                escaped(&serde_json::to_string(work)?)
                            ));
                        }
                        xml.push_str("</tentaflow:user>");
                    }
                    if let Some(repeat) = &node.repeat {
                        let output = match repeat {
                            ProcessRepeatSpec::MultiInstance {
                                output_collection_variable,
                                ..
                            }
                            | ProcessRepeatSpec::StructuredLoop {
                                output_collection_variable,
                                ..
                            } => output_collection_variable,
                        };
                        xml.push_str(&format!(
                            "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                            escaped(output)
                        ));
                    }
                    xml.push_str("</bpmn:extensionElements>");
                    write_repeat_xml(xml, node, used_ids)?;
                    xml.push_str(&format!("</bpmn:{tag}>"));
                }
            }
            ProcessNodeKind::ScriptTask {
                script,
                output_mapping,
            } => {
                xml.push('>');
                if !output_mapping.is_empty() || node.repeat.is_some() {
                    xml.push_str("<bpmn:extensionElements>");
                    if !output_mapping.is_empty() {
                        xml.push_str(&format!("<tentaflow:scriptTask><tentaflow:outputMapping>{}</tentaflow:outputMapping></tentaflow:scriptTask>",
                            escaped(&serde_json::to_string(output_mapping)?)));
                    }
                    if let Some(repeat) = &node.repeat {
                        let output = match repeat {
                            ProcessRepeatSpec::MultiInstance {
                                output_collection_variable,
                                ..
                            }
                            | ProcessRepeatSpec::StructuredLoop {
                                output_collection_variable,
                                ..
                            } => output_collection_variable,
                        };
                        xml.push_str(&format!(
                            "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                            escaped(output)
                        ));
                    }
                    xml.push_str("</bpmn:extensionElements>");
                }
                write_repeat_xml(xml, node, used_ids)?;
                xml.push_str(&format!(
                    "<bpmn:script>{}</bpmn:script></bpmn:{tag}>",
                    escaped(script)
                ));
            }
            ProcessNodeKind::ManualTask {
                assignee_user_id,
                instructions,
            } => {
                xml.push('>');
                if !instructions.is_empty() {
                    xml.push_str(&format!(
                        "<bpmn:documentation textFormat=\"text/plain\">{}</bpmn:documentation>",
                        escaped(instructions)
                    ));
                }
                xml.push_str("<bpmn:extensionElements><tentaflow:manual");
                if let Some(assignee) = assignee_user_id {
                    xml.push_str(&format!(" assigneeUserId=\"{}\"", escaped(assignee)));
                }
                xml.push_str("/>");
                if let Some(repeat) = &node.repeat {
                    let output = match repeat {
                        ProcessRepeatSpec::MultiInstance {
                            output_collection_variable,
                            ..
                        }
                        | ProcessRepeatSpec::StructuredLoop {
                            output_collection_variable,
                            ..
                        } => output_collection_variable,
                    };
                    xml.push_str(&format!(
                        "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                        escaped(output)
                    ));
                }
                xml.push_str("</bpmn:extensionElements>");
                write_repeat_xml(xml, node, used_ids)?;
                xml.push_str("</bpmn:manualTask>");
            }
            ProcessNodeKind::SendTask {
                target,
                correlation_expression,
                payload_expression,
                ttl_seconds,
                ..
            } => {
                let config = serde_json::json!({ "target": target, "correlation_expression": correlation_expression,
                    "payload_expression": payload_expression, "ttl_seconds": ttl_seconds });
                xml.push_str(&format!(
                    "><bpmn:extensionElements><tentaflow:sendTask>{}</tentaflow:sendTask>",
                    escaped(&serde_json::to_string(&config)?)
                ));
                if let Some(repeat) = &node.repeat {
                    let output = match repeat {
                        ProcessRepeatSpec::MultiInstance {
                            output_collection_variable,
                            ..
                        }
                        | ProcessRepeatSpec::StructuredLoop {
                            output_collection_variable,
                            ..
                        } => output_collection_variable,
                    };
                    xml.push_str(&format!(
                        "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                        escaped(output)
                    ));
                }
                xml.push_str("</bpmn:extensionElements>");
                write_repeat_xml(xml, node, used_ids)?;
                xml.push_str("</bpmn:sendTask>");
            }
            ProcessNodeKind::ReceiveTask {
                correlation_expression,
                output_mapping,
                ..
            } => {
                let config = serde_json::json!({ "correlation_expression": correlation_expression,
                    "output_mapping": output_mapping });
                xml.push_str(&format!(
                    "><bpmn:extensionElements><tentaflow:receiveTask>{}</tentaflow:receiveTask>",
                    escaped(&serde_json::to_string(&config)?)
                ));
                if let Some(repeat) = &node.repeat {
                    let output = match repeat {
                        ProcessRepeatSpec::MultiInstance {
                            output_collection_variable,
                            ..
                        }
                        | ProcessRepeatSpec::StructuredLoop {
                            output_collection_variable,
                            ..
                        } => output_collection_variable,
                    };
                    xml.push_str(&format!(
                        "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                        escaped(output)
                    ));
                }
                xml.push_str("</bpmn:extensionElements>");
                write_repeat_xml(xml, node, used_ids)?;
                xml.push_str("</bpmn:receiveTask>");
            }
            ProcessNodeKind::ServiceTask {
                flow_id,
                input_mapping,
                output_mapping,
                verification,
                timeout_seconds,
                result_expression,
                implementation,
                retry,
            } => {
                let verify = match verification {
                    ActivityVerification::Human => "human",
                    ActivityVerification::Condition { .. } => "condition",
                    ActivityVerification::Test { .. } => "test",
                    ActivityVerification::Critic { .. } => "critic",
                };
                let source = match implementation {
                    ServiceImplementation::Flow => format!("flowId=\"{}\"", escaped(flow_id)),
                    ServiceImplementation::AddonTool { addon_id, tool_name } => format!(
                        "implementation=\"tool\" addonId=\"{}\" toolName=\"{}\"",
                        escaped(addon_id),
                        escaped(tool_name)
                    ),
                    ServiceImplementation::Block { node_type, .. } => format!(
                        "implementation=\"block\" nodeType=\"{}\"",
                        escaped(node_type)
                    ),
                    ServiceImplementation::Agent { agent_id, max_iterations, .. } => format!(
                        "implementation=\"agent\" agentId=\"{}\" maxIterations=\"{max_iterations}\"",
                        escaped(agent_id)
                    ),
                    ServiceImplementation::Unbound { origin } => format!(
                        "implementation=\"unbound\" origin=\"{}\"",
                        escaped(origin)
                    ),
                };
                let verification_attrs = match verification {
                    ActivityVerification::Test { flow_id, on_failure } => format!(
                        " verificationFlowId=\"{}\" onFailure=\"{}\"",
                        escaped(flow_id),
                        failure_text(*on_failure)
                    ),
                    ActivityVerification::Critic { agent_id, on_failure, .. } => format!(
                        " verificationAgentId=\"{}\" onFailure=\"{}\"",
                        escaped(agent_id),
                        failure_text(*on_failure)
                    ),
                    ActivityVerification::Human | ActivityVerification::Condition { .. } => {
                        String::new()
                    }
                };
                xml.push_str(&format!("><bpmn:extensionElements><tentaflow:service {source} timeoutSeconds=\"{timeout_seconds}\" verification=\"{verify}\"{verification_attrs}>"));
                if !input_mapping.is_empty() {
                    xml.push_str(&format!(
                        "<tentaflow:inputMapping>{}</tentaflow:inputMapping>",
                        escaped(&serde_json::to_string(input_mapping)?)
                    ));
                }
                if !output_mapping.is_empty() {
                    xml.push_str(&format!(
                        "<tentaflow:outputMapping>{}</tentaflow:outputMapping>",
                        escaped(&serde_json::to_string(output_mapping)?)
                    ));
                }
                if let ActivityVerification::Condition { expression } = verification {
                    xml.push_str(&format!(
                        "<tentaflow:condition>{}</tentaflow:condition>",
                        escaped(expression)
                    ));
                }
                if let ActivityVerification::Critic { criteria, .. } = verification {
                    xml.push_str(&format!(
                        "<tentaflow:criteria>{}</tentaflow:criteria>",
                        escaped(criteria)
                    ));
                }
                if let Some(expression) = result_expression {
                    xml.push_str(&format!(
                        "<tentaflow:resultExpression>{}</tentaflow:resultExpression>",
                        escaped(expression)
                    ));
                }
                if let ServiceImplementation::Block { config, .. } = implementation {
                    xml.push_str(&format!(
                        "<tentaflow:blockConfig>{}</tentaflow:blockConfig>",
                        escaped(&serde_json::to_string(&super::repository::canonical_json_value(config))?)
                    ));
                }
                if let ServiceImplementation::Agent {
                    goal_expression,
                    allowed_tools,
                    output_schema,
                    ..
                } = implementation
                {
                    let config = AgentConfigXml {
                        goal_expression: goal_expression.clone(),
                        allowed_tools: allowed_tools.clone(),
                        output_schema: output_schema
                            .as_ref()
                            .map(super::repository::canonical_json_value),
                    };
                    xml.push_str(&format!(
                        "<tentaflow:agentConfig>{}</tentaflow:agentConfig>",
                        escaped(&serde_json::to_string(&config)?)
                    ));
                }
                if let Some(policy) = retry {
                    xml.push_str(&retry_policy_xml(policy));
                }
                xml.push_str("</tentaflow:service>");
                if let Some(repeat) = &node.repeat {
                    let output = match repeat {
                        ProcessRepeatSpec::MultiInstance {
                            output_collection_variable,
                            ..
                        }
                        | ProcessRepeatSpec::StructuredLoop {
                            output_collection_variable,
                            ..
                        } => output_collection_variable,
                    };
                    xml.push_str(&format!(
                        "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                        escaped(output)
                    ));
                }
                xml.push_str("</bpmn:extensionElements>");
                write_repeat_xml(xml, node, used_ids)?;
                xml.push_str(&format!("</bpmn:{tag}>"));
            }
            ProcessNodeKind::SubProcess {
                body,
                input_mapping,
                output_mapping,
            } => {
                xml.push_str("><bpmn:extensionElements><tentaflow:subProcess>");
                xml.push_str(&format!(
                    "<tentaflow:variables>{}</tentaflow:variables>",
                    escaped(&serde_json::to_string(&body.variables)?)
                ));
                if !input_mapping.is_empty() {
                    xml.push_str(&format!(
                        "<tentaflow:inputMapping>{}</tentaflow:inputMapping>",
                        escaped(&serde_json::to_string(input_mapping)?)
                    ));
                }
                if !output_mapping.is_empty() {
                    xml.push_str(&format!(
                        "<tentaflow:outputMapping>{}</tentaflow:outputMapping>",
                        escaped(&serde_json::to_string(output_mapping)?)
                    ));
                }
                xml.push_str("</tentaflow:subProcess>");
                if let Some(repeat) = &node.repeat {
                    let output = match repeat {
                        ProcessRepeatSpec::MultiInstance {
                            output_collection_variable,
                            ..
                        }
                        | ProcessRepeatSpec::StructuredLoop {
                            output_collection_variable,
                            ..
                        } => output_collection_variable,
                    };
                    xml.push_str(&format!(
                        "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                        escaped(output)
                    ));
                }
                xml.push_str("</bpmn:extensionElements>");
                write_repeat_xml(xml, node, used_ids)?;
                write_graph(
                    xml,
                    &body.nodes,
                    &body.sequence_flows,
                    body.modeling.as_ref(),
                    call_prefixes,
                    used_ids,
                )?;
                xml.push_str(&format!("</bpmn:{tag}>"));
            }
            ProcessNodeKind::CallActivity(call) => {
                match &call.target {
                    ProcessCallTarget::PublishedBody {
                        definition_id,
                        version,
                        ..
                    } => {
                        xml.push_str(&format!("><bpmn:extensionElements><tentaflow:callActivity definitionId=\"{}\" version=\"{}\">",
                            escaped(definition_id), version));
                    }
                    ProcessCallTarget::LocalBody { .. } => {
                        xml.push_str(
                            "><bpmn:extensionElements><tentaflow:callActivity localBody=\"true\">",
                        );
                    }
                }
                if !call.input_mapping.is_empty() {
                    xml.push_str(&format!(
                        "<tentaflow:inputMapping>{}</tentaflow:inputMapping>",
                        escaped(&serde_json::to_string(&call.input_mapping)?)
                    ));
                }
                if !call.output_mapping.is_empty() {
                    xml.push_str(&format!(
                        "<tentaflow:outputMapping>{}</tentaflow:outputMapping>",
                        escaped(&serde_json::to_string(&call.output_mapping)?)
                    ));
                }
                xml.push_str("</tentaflow:callActivity>");
                if let Some(repeat) = &node.repeat {
                    let output = match repeat {
                        ProcessRepeatSpec::MultiInstance {
                            output_collection_variable,
                            ..
                        }
                        | ProcessRepeatSpec::StructuredLoop {
                            output_collection_variable,
                            ..
                        } => output_collection_variable,
                    };
                    xml.push_str(&format!(
                        "<tentaflow:repeat outputCollectionVariable=\"{}\"/>",
                        escaped(output)
                    ));
                }
                xml.push_str("</bpmn:extensionElements>");
                write_repeat_xml(xml, node, used_ids)?;
                xml.push_str(&format!("</bpmn:{tag}>"));
            }
            _ => xml.push_str("/>"),
        }
    }
    for flow in flows {
        xml.push_str(&format!(
            "<bpmn:sequenceFlow id=\"{}\" sourceRef=\"{}\" targetRef=\"{}\"",
            escaped(&flow.id),
            escaped(&flow.source_id),
            escaped(&flow.target_id)
        ));
        if flow.call_start_node_id.is_some() || flow.condition.is_some() {
            xml.push('>');
            if let Some(start) = &flow.call_start_node_id {
                xml.push_str(&format!("<bpmn:extensionElements><tentaflow:callStart startNodeId=\"{}\"/></bpmn:extensionElements>",
                    escaped(start)));
            }
            if let Some(expression) = &flow.condition {
                xml.push_str(&format!("<bpmn:conditionExpression language=\"https://cel.dev/spec\">{}</bpmn:conditionExpression>",
                    escaped(expression)));
            }
            xml.push_str("</bpmn:sequenceFlow>");
        } else {
            xml.push_str("/>");
        }
    }
    if let Some(modeling) = modeling {
        for annotation in &modeling.text_annotations {
            xml.push_str(&format!("<bpmn:textAnnotation id=\"{}\" textFormat=\"text/plain\"><bpmn:text>{}</bpmn:text></bpmn:textAnnotation>",
                escaped(&annotation.id), escaped(&annotation.text)));
        }
        for association in &modeling.associations {
            xml.push_str(&format!(
                "<bpmn:association id=\"{}\" sourceRef=\"{}\" targetRef=\"{}\"/>",
                escaped(&association.id),
                escaped(&association.source_ref),
                escaped(&association.target_ref)
            ));
        }
    }
    Ok(())
}

pub fn export_xml(model: &ProcessModel) -> Result<String> {
    validate_interchange_model(model)?;
    let namespace = model.target_namespace.as_deref().unwrap_or(TF);
    let has_repeat = super::model::all_nodes(model)
        .iter()
        .any(|node| node.repeat.is_some());
    let declarations = !model.messages.is_empty()
        || !model.errors.is_empty()
        || !model.escalations.is_empty()
        || !model.signals.is_empty()
        || !model.data_stores.is_empty()
        || super::model::all_nodes(model).iter().any(|node| {
            matches!(
                &node.kind,
                ProcessNodeKind::LinkThrow { definition }
                    | ProcessNodeKind::LinkCatch { definition }
                    if !definition.source_refs.is_empty() || definition.target_ref.is_some()
            )
        });
    let call_namespaces: BTreeSet<_> = super::model::all_nodes(model)
        .into_iter()
        .filter_map(|node| {
            if let ProcessNodeKind::CallActivity(call) = &node.kind {
                let called_element = match &call.target {
                    ProcessCallTarget::PublishedBody { called_element, .. }
                    | ProcessCallTarget::LocalBody { called_element } => called_element,
                };
                Some(called_element.namespace_uri.clone())
            } else {
                None
            }
        })
        .collect();
    let mut call_prefixes = BTreeMap::new();
    let tns = if declarations
        || has_repeat
        || call_namespaces.contains(namespace)
        || model.collaboration.is_some()
    {
        call_prefixes.insert(namespace.to_string(), "tns".to_string());
        format!(" xmlns:tns=\"{}\"", escaped(namespace))
    } else {
        String::new()
    };
    let mut call_namespaces_xml = String::new();
    for (index, uri) in call_namespaces
        .into_iter()
        .filter(|uri| uri.as_str() != namespace)
        .enumerate()
    {
        let prefix = format!("call{}", index + 1);
        call_namespaces_xml.push_str(&format!(" xmlns:{prefix}=\"{}\"", escaped(&uri)));
        call_prefixes.insert(uri, prefix);
    }
    let has_io_assignment = super::model::all_nodes(model).iter().any(|node| {
        node.activity_io.as_ref().is_some_and(|io| {
            io.input_associations.iter().any(|association| {
                matches!(association, ProcessInputAssociation::CelAssignment { .. })
            })
        })
    });
    let xsi = if has_repeat || has_io_assignment {
        format!(" xmlns:xsi=\"{XSI}\"")
    } else {
        String::new()
    };
    let mut xml=format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><bpmn:definitions xmlns:bpmn=\"{BPMN}\" xmlns:bpmndi=\"{BPMNDI}\" xmlns:dc=\"{DC}\" xmlns:di=\"{DI}\" xmlns:tentaflow=\"{TF}\"{tns}{call_namespaces_xml}{xsi} targetNamespace=\"{}\">", escaped(namespace));
    for message in &model.messages {
        xml.push_str(&format!(
            "<bpmn:message id=\"{}\" name=\"{}\"/>",
            escaped(&message.message_id),
            escaped(&message.name)
        ));
    }
    for error in &model.errors {
        xml.push_str(&format!(
            "<bpmn:error id=\"{}\" name=\"{}\" errorCode=\"{}\"/>",
            escaped(&error.error_id),
            escaped(&error.name),
            escaped(&error.error_code)
        ));
    }
    for escalation in &model.escalations {
        xml.push_str(&format!(
            "<bpmn:escalation id=\"{}\" name=\"{}\" escalationCode=\"{}\"/>",
            escaped(&escalation.escalation_id),
            escaped(&escalation.name),
            escaped(&escalation.escalation_code)
        ));
    }
    for signal in &model.signals {
        xml.push_str(&format!(
            "<bpmn:signal id=\"{}\" name=\"{}\"/>",
            escaped(&signal.signal_id),
            escaped(&signal.name)
        ));
    }
    for store in &model.data_stores {
        xml.push_str(&format!("<bpmn:dataStore id=\"{}\"", escaped(&store.id)));
        if let Some(name) = &store.name {
            xml.push_str(&format!(" name=\"{}\"", escaped(name)));
        }
        if let Some(capacity) = store.capacity {
            xml.push_str(&format!(" capacity=\"{capacity}\""));
        }
        if let Some(is_unlimited) = store.is_unlimited {
            xml.push_str(&format!(" isUnlimited=\"{is_unlimited}\""));
        }
        xml.push_str("/>");
    }
    xml.push_str(&format!(
        "<bpmn:process id=\"{}\"{} isExecutable=\"true\">",
        escaped(&model.process_id),
        model
            .process_name
            .as_ref()
            .map_or(String::new(), |name| format!(" name=\"{}\"", escaped(name)))
    ));
    xml.push_str(&format!(
        "<bpmn:extensionElements><tentaflow:variables>{}</tentaflow:variables>",
        escaped(&serde_json::to_string(&model.variables)?)
    ));
    if let Some(timezone) = &model.timer_timezone {
        xml.push_str(&format!(
            "<tentaflow:timerTimezone>{}</tentaflow:timerTimezone>",
            escaped(timezone)
        ));
    }
    if let Some(calendar) = &model.work_calendar {
        xml.push_str(&format!(
            "<tentaflow:workCalendar>{}</tentaflow:workCalendar>",
            escaped(&serde_json::to_string(calendar)?)
        ));
    }
    if let Some(pin) = &model.calendar_pin {
        xml.push_str(&format!(
            "<tentaflow:calendarPin>{}</tentaflow:calendarPin>",
            escaped(&serde_json::to_string(pin)?)
        ));
    }
    if !model.fields.is_empty() {
        xml.push_str(&format!(
            "<tentaflow:fields>{}</tentaflow:fields>",
            escaped(&serde_json::to_string(&model.fields)?)
        ));
    }
    if let Some(application) = &model.application {
        xml.push_str(&format!(
            "<tentaflow:application>{}</tentaflow:application>",
            escaped(&serde_json::to_string(application)?)
        ));
    }
    xml.push_str("</bpmn:extensionElements>");
    let mut used_ids = HashSet::from([model.process_id.clone()]);
    used_ids.extend(
        model
            .messages
            .iter()
            .map(|declaration| declaration.message_id.clone()),
    );
    used_ids.extend(
        model
            .errors
            .iter()
            .map(|declaration| declaration.error_id.clone()),
    );
    used_ids.extend(
        model
            .escalations
            .iter()
            .map(|declaration| declaration.escalation_id.clone()),
    );
    used_ids.extend(
        model
            .signals
            .iter()
            .map(|declaration| declaration.signal_id.clone()),
    );
    used_ids.extend(model.sequence_flows.iter().map(|flow| flow.id.clone()));
    let mut shapes = Vec::new();
    let mut edges = Vec::new();
    let mut modeling_shapes = Vec::new();
    let mut modeling_edges = Vec::new();
    collect_diagram(
        &model.nodes,
        &model.diagram,
        &mut shapes,
        &mut edges,
        &mut modeling_shapes,
        &mut modeling_edges,
        &mut used_ids,
    );
    write_graph(
        &mut xml,
        &model.nodes,
        &model.sequence_flows,
        model.modeling.as_ref(),
        &call_prefixes,
        &mut used_ids,
    )?;
    xml.push_str("</bpmn:process>");
    for process in &model.additional_processes {
        used_ids.insert(process.process_id.clone());
        used_ids.extend(process.sequence_flows.iter().map(|flow| flow.id.clone()));
        xml.push_str(&format!(
            "<bpmn:process id=\"{}\"{} isExecutable=\"true\">",
            escaped(&process.process_id),
            process
                .process_name
                .as_ref()
                .map_or(String::new(), |name| format!(" name=\"{}\"", escaped(name)))
        ));
        xml.push_str(&format!(
            "<bpmn:extensionElements><tentaflow:variables>{}</tentaflow:variables>",
            escaped(&serde_json::to_string(&process.variables)?)
        ));
        if let Some(timezone) = &process.timer_timezone {
            xml.push_str(&format!(
                "<tentaflow:timerTimezone>{}</tentaflow:timerTimezone>",
                escaped(timezone)
            ));
        }
        if let Some(calendar) = &process.work_calendar {
            xml.push_str(&format!(
                "<tentaflow:workCalendar>{}</tentaflow:workCalendar>",
                escaped(&serde_json::to_string(calendar)?)
            ));
        }
        if let Some(pin) = &process.calendar_pin {
            xml.push_str(&format!(
                "<tentaflow:calendarPin>{}</tentaflow:calendarPin>",
                escaped(&serde_json::to_string(pin)?)
            ));
        }
        xml.push_str("</bpmn:extensionElements>");
        write_graph(
            &mut xml,
            &process.nodes,
            &process.sequence_flows,
            process.modeling.as_ref(),
            &call_prefixes,
            &mut used_ids,
        )?;
        xml.push_str("</bpmn:process>");
    }
    if let Some(collaboration) = &model.collaboration {
        used_ids.insert(collaboration.id.clone());
        xml.push_str(&format!(
            "<bpmn:collaboration id=\"{}\"",
            escaped(&collaboration.id)
        ));
        if let Some(name) = &collaboration.name {
            xml.push_str(&format!(" name=\"{}\"", escaped(name)));
        }
        xml.push('>');
        for participant in &collaboration.participants {
            used_ids.insert(participant.id.clone());
            xml.push_str(&format!(
                "<bpmn:participant id=\"{}\"",
                escaped(&participant.id)
            ));
            if let Some(name) = &participant.name {
                xml.push_str(&format!(" name=\"{}\"", escaped(name)));
            }
            if let Some(reference) = &participant.process_ref {
                xml.push_str(&format!(
                    " processRef=\"tns:{}\"",
                    escaped(&reference.process_id)
                ));
            }
            xml.push_str("/>");
        }
        for flow in &collaboration.message_flows {
            used_ids.insert(flow.id.clone());
            xml.push_str(&format!(
                "<bpmn:messageFlow id=\"{}\" sourceRef=\"{}\" targetRef=\"{}\"",
                escaped(&flow.id),
                escaped(&flow.source_ref),
                escaped(&flow.target_ref)
            ));
            if let Some(message) = &flow.message_ref {
                xml.push_str(&format!(" messageRef=\"tns:{}\"", escaped(message)));
            }
            xml.push_str("/>");
        }
        xml.push_str("</bpmn:collaboration>");
    }
    for process in &model.additional_processes {
        let mut process_shapes = Vec::new();
        let mut process_edges = Vec::new();
        let mut process_modeling_shapes = Vec::new();
        let mut process_modeling_edges = Vec::new();
        collect_diagram(
            &process.nodes,
            &process.diagram,
            &mut process_shapes,
            &mut process_edges,
            &mut process_modeling_shapes,
            &mut process_modeling_edges,
            &mut used_ids,
        );
    }
    let subprocess_ids: HashSet<&str> = super::model::all_nodes(model)
        .into_iter()
        .filter(|node| {
            matches!(
                node.kind,
                ProcessNodeKind::SubProcess { .. } | ProcessNodeKind::CallActivity(..)
            )
        })
        .map(|node| node.id.as_str())
        .collect();
    write_process_diagram(
        &mut xml,
        &model.process_id,
        &shapes,
        &edges,
        &modeling_shapes,
        &modeling_edges,
        &subprocess_ids,
        &mut used_ids,
    );
    for process in &model.additional_processes {
        let mut process_shapes = Vec::new();
        let mut process_edges = Vec::new();
        let mut process_modeling_shapes = Vec::new();
        let mut process_modeling_edges = Vec::new();
        collect_diagram(
            &process.nodes,
            &process.diagram,
            &mut process_shapes,
            &mut process_edges,
            &mut process_modeling_shapes,
            &mut process_modeling_edges,
            &mut used_ids,
        );
        write_process_diagram(
            &mut xml,
            &process.process_id,
            &process_shapes,
            &process_edges,
            &process_modeling_shapes,
            &process_modeling_edges,
            &subprocess_ids,
            &mut used_ids,
        );
    }
    if let Some(collaboration) = &model.collaboration {
        if !collaboration.diagram.modeling_shapes.is_empty()
            || !collaboration.diagram.modeling_edges.is_empty()
        {
            let diagram_id = generated_xml_id("Diagram_1", &mut used_ids);
            let plane_id = generated_xml_id("Plane_1", &mut used_ids);
            xml.push_str(&format!(
                "<bpmndi:BPMNDiagram id=\"{}\"><bpmndi:BPMNPlane id=\"{}\" bpmnElement=\"{}\">",
                escaped(&diagram_id),
                escaped(&plane_id),
                escaped(&collaboration.id)
            ));
            for shape in &collaboration.diagram.modeling_shapes {
                xml.push_str(&format!("<bpmndi:BPMNShape id=\"{}\" bpmnElement=\"{}\"><dc:Bounds x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></bpmndi:BPMNShape>",
                    escaped(&shape.di_id), escaped(&shape.element_id),
                    shape.x, shape.y, shape.width, shape.height));
            }
            for edge in &collaboration.diagram.modeling_edges {
                xml.push_str(&format!(
                    "<bpmndi:BPMNEdge id=\"{}\" bpmnElement=\"{}\">",
                    escaped(&edge.di_id),
                    escaped(&edge.element_id)
                ));
                for point in &edge.waypoints {
                    xml.push_str(&format!(
                        "<di:waypoint x=\"{}\" y=\"{}\"/>",
                        point.x, point.y
                    ));
                }
                xml.push_str("</bpmndi:BPMNEdge>");
            }
            xml.push_str("</bpmndi:BPMNPlane></bpmndi:BPMNDiagram>");
        }
    }
    xml.push_str("</bpmn:definitions>");
    ensure!(
        xml.len() <= MAX_MODEL_BYTES,
        "exported BPMN XML exceeds 512 KiB"
    );
    Ok(xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_rejects_duplicate_bpmn_and_di_ids_with_element_and_byte_context() {
        let mut model = super::super::model::starter_model();
        model.target_namespace = Some("urn:example:orders:v1".into());
        model.messages = vec![ProcessMessageDeclaration {
            message_id: "Diagram_1".into(),
            name: "order.received".into(),
        }];
        model.nodes[0].kind = ProcessNodeKind::MessageStart {
            message_ref: "Diagram_1".into(),
            output_mapping: BTreeMap::new(),
        };
        model.diagram.shapes.push(ProcessShape {
            element_id: "Start_1".into(),
            x: 20.0,
            y: 30.0,
            width: 56.0,
            height: 56.0,
        });
        let xml = export_xml(&model).unwrap();
        for (duplicate, id) in [
            (
                xml.replace(
                    "<bpmndi:BPMNDiagram id=\"Diagram_1_2\"",
                    "<bpmndi:BPMNDiagram id=\"Diagram_1\"",
                ),
                "Diagram_1",
            ),
            (
                xml.replace(
                    "<bpmndi:BPMNShape id=\"DI_Start_1\"",
                    "<bpmndi:BPMNShape id=\"Start_1\"",
                ),
                "Start_1",
            ),
        ] {
            let (parsed, diagnostics) = import_xml(&duplicate);
            assert!(parsed.is_none());
            assert_eq!(diagnostics.len(), 1);
            assert!(diagnostics[0].fatal);
            assert_eq!(diagnostics[0].element_id.as_deref(), Some(id));
            assert!(diagnostics[0].offset.is_some());
            assert!(diagnostics[0].message.contains("duplicate XML ID"));
        }
    }

    #[test]
    fn trusted_calendar_pin_xml_round_trips_stale_and_rejects_forged_digest() {
        use tentaflow_protocol::processes::{HolidayPolicy, WorkWindow};
        let mut model = super::super::model::starter_model();
        model.timer_timezone = Some("Europe/Warsaw".into());
        model.work_calendar = Some(ProcessWorkCalendar {
            name: "Office & contracts".into(),
            weekly_windows: vec![WorkWindow {
                weekday: 1,
                start_minute: 540,
                end_minute: 1020,
            }],
            manual_days_off: Vec::new(),
            holiday_policy: HolidayPolicy::PolandStatutory,
        });
        model.calendar_pin = Some(
            super::super::calendar::mint_calendar_pin(
                model.work_calendar.as_ref().unwrap(),
                "Europe/Warsaw",
            )
            .unwrap(),
        );
        let xml = export_xml(&model).unwrap();
        assert!(xml.contains("<tentaflow:calendarPin>"));
        let (restored, diagnostics) = import_xml(&xml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(restored.unwrap(), model);

        let pin = model.calendar_pin.as_mut().unwrap();
        pin.sha256 = "0".repeat(64);
        let forged = serde_json::to_string(pin).unwrap();
        let canonical = xml
            .split("<tentaflow:calendarPin>")
            .nth(1)
            .unwrap()
            .split("</tentaflow:calendarPin>")
            .next()
            .unwrap();
        let forged_xml = xml.replacen(canonical, &escaped(&forged), 1);
        let (rejected, diagnostics) = import_xml(&forged_xml);
        assert!(rejected.is_none());
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.fatal
            && diagnostic.element_id.as_deref() == Some(model.process_id.as_str())));

        model.calendar_pin = Some(
            super::super::calendar::mint_calendar_pin(
                model.work_calendar.as_ref().unwrap(),
                "Europe/Warsaw",
            )
            .unwrap(),
        );
        model.work_calendar.as_mut().unwrap().name = "Revised office".into();
        let stale_xml = export_xml(&model).unwrap();
        let (restored, diagnostics) = import_xml(&stale_xml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(restored.unwrap(), model);
    }

    #[test]
    fn supported_xml_round_trip_preserves_ids_and_di() {
        let mut model = super::super::model::starter_model();
        model
            .variables
            .insert("text".into(), serde_json::json!("a\rb"));
        model
            .variables
            .insert("text_crlf".into(), serde_json::json!("a\r\nb"));
        model.variables.insert(
            "threshold_value".into(),
            serde_json::json!({
                "nested_key": {"label": "R&D \"Łódź\" <check>", "enabled": true},
                "items": ["<first>", "second & third"],
                "limit": 3.5
            }),
        );
        model
            .variables
            .insert("xml_text".into(), serde_json::json!("<tag attr=\"&\">"));
        model.nodes.push(ProcessNode {
            activity_io: None,
            repeat: None,
            id: "Review_1".into(),
            name: "R&D \"Łódź\"".into(),
            kind: ProcessNodeKind::UserTask {
                assignee_user_id: None,
                output_mapping: BTreeMap::new(),
                work: None,
            },
        });
        model.nodes.push(ProcessNode {
            activity_io: None,
            repeat: None,
            id: "Route_1".into(),
            name: "Route".into(),
            kind: ProcessNodeKind::ExclusiveGateway {
                default_flow_id: Some("Flow_4".into()),
            },
        });
        model.nodes.push(ProcessNode {
            activity_io: None,
            repeat: None,
            id: "Service_1".into(),
            name: "Check".into(),
            kind: ProcessNodeKind::ServiceTask {
                retry: None,
                flow_id: "flow-123".into(),
                input_mapping: BTreeMap::from([(
                    "condition_input".into(),
                    "vars.text == \"\"\"a\rb\"\"\"".into(),
                )]),
                output_mapping: BTreeMap::from([(
                    "condition_output".into(),
                    "vars.text_crlf == \"\"\"a\r\nb\"\"\"".into(),
                )]),
                verification: ActivityVerification::Condition {
                    expression:
                        "vars.text == \"\"\"a\rb\"\"\" && vars.text_crlf == \"\"\"a\r\nb\"\"\""
                            .into(),
                },
                timeout_seconds: 60,
                result_expression: None,
                implementation: Default::default(),
            },
        });
        model.sequence_flows[0].target_id = "Review_1".into();
        model.sequence_flows.push(ProcessSequenceFlow {
            call_start_node_id: None,
            id: "Flow_2".into(),
            source_id: "Review_1".into(),
            target_id: "Route_1".into(),
            condition: None,
        });
        model.sequence_flows.push(ProcessSequenceFlow {
            call_start_node_id: None,
            id: "Flow_3".into(),
            source_id: "Route_1".into(),
            target_id: "Service_1".into(),
            condition: Some("vars.text == \"\"\"a\rb\"\"\"".into()),
        });
        model.sequence_flows.push(ProcessSequenceFlow {
            call_start_node_id: None,
            id: "Flow_4".into(),
            source_id: "Route_1".into(),
            target_id: "End_1".into(),
            condition: None,
        });
        model.sequence_flows.push(ProcessSequenceFlow {
            call_start_node_id: None,
            id: "Flow_5".into(),
            source_id: "Service_1".into(),
            target_id: "End_1".into(),
            condition: None,
        });
        model.diagram.shapes.push(ProcessShape {
            element_id: "Start_1".into(),
            x: 10.0,
            y: 20.0,
            width: 36.0,
            height: 36.0,
        });
        model.diagram.edges.push(ProcessEdgeDiagram {
            sequence_flow_id: "Flow_1".into(),
            waypoints: vec![
                ProcessPoint { x: 46.0, y: 38.0 },
                ProcessPoint { x: 100.0, y: 38.0 },
            ],
        });
        let xml = export_xml(&model).unwrap();
        assert!(xml.contains("R&amp;D"));
        assert!(xml.contains("&amp;&amp;"));
        assert!(xml.contains("<tentaflow:variables>"));
        assert!(xml.contains("threshold_value"));
        assert!(xml.contains("&#13;"));
        let (parsed, diagnostics) = import_xml(&xml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(parsed.as_ref(), Some(&model));
        for actual in [&model, parsed.as_ref().unwrap()] {
            let variables = actual
                .variables
                .iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        crate::flow_engine::envelope::FlowValue::Json(value.clone()),
                    )
                })
                .collect::<BTreeMap<_, _>>();
            let payload = crate::flow_engine::envelope::FlowValue::Json(
                serde_json::to_value(&actual.variables).unwrap(),
            );
            let artifacts = HashMap::new();
            let meta = BTreeMap::new();
            let scope = crate::flow_engine::expr::ExprScope {
                vars: &variables,
                payload: &payload,
                artifacts: &artifacts,
                meta: &meta,
                extras: &[],
            };
            let service = actual
                .nodes
                .iter()
                .find(|node| node.id == "Service_1")
                .unwrap();
            let ProcessNodeKind::ServiceTask {
                input_mapping,
                output_mapping,
                verification: ActivityVerification::Condition { expression },
                ..
            } = &service.kind
            else {
                panic!("expected service condition");
            };
            for condition in [
                expression.as_str(),
                actual
                    .sequence_flows
                    .iter()
                    .find(|flow| flow.id == "Flow_3")
                    .and_then(|flow| flow.condition.as_deref())
                    .unwrap(),
                input_mapping["condition_input"].as_str(),
                output_mapping["condition_output"].as_str(),
            ] {
                assert!(crate::flow_engine::expr::evaluate_bool(condition, &scope, None).unwrap());
            }
        }
    }

    #[test]
    fn foreign_namespace_and_unsupported_element_are_rejected() {
        let xml = export_xml(&super::super::model::starter_model()).unwrap();
        assert!(import_xml(&xml.replace(BPMN, "https://evil.example/bpmn"))
            .0
            .is_none());
        assert!(
            import_xml(&xml.replace("<bpmn:endEvent", "<bpmn:scriptTask"))
                .0
                .is_none()
        );
        assert!(
            import_xml(&xml.replace("<bpmn:endEvent", "<!DOCTYPE bogus><bpmn:endEvent"))
                .0
                .is_none()
        );
    }

    #[test]
    fn process_variables_reject_duplicate_non_object_malformed_and_oversized_json() {
        let xml = export_xml(&super::super::model::starter_model()).unwrap();
        let original = "<tentaflow:variables>{}</tentaflow:variables>";
        assert!(xml.contains(original));
        let cases = [
            (
                format!("{original}<tentaflow:variables>{{}}</tentaflow:variables>"),
                "variables",
            ),
            (
                "<tentaflow:variables>[1]</tentaflow:variables>".into(),
                "variables",
            ),
            (
                "<tentaflow:variables>{</tentaflow:variables>".into(),
                "variables",
            ),
            (
                format!(
                    "<tentaflow:variables>{}</tentaflow:variables>",
                    "x".repeat(MAX_VARIABLE_BYTES + 1)
                ),
                "variables",
            ),
        ];
        for (replacement, element) in cases {
            let invalid = xml.replacen(original, &replacement, 1);
            let (parsed, diagnostics) = import_xml(&invalid);
            assert!(parsed.is_none(), "{element} was silently accepted");
            assert_eq!(diagnostics.len(), 1);
            assert!(diagnostics[0].fatal);
            assert!(diagnostics[0].message.contains(element));
            assert!(diagnostics[0]
                .offset
                .is_some_and(|offset| offset < invalid.len()));
        }

        let duplicate_extension = xml.replacen(
            "</bpmn:extensionElements>",
            "</bpmn:extensionElements><bpmn:extensionElements><tentaflow:variables>{}</tentaflow:variables></bpmn:extensionElements>",
            1,
        );
        let (parsed, diagnostics) = import_xml(&duplicate_extension);
        assert!(parsed.is_none());
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].fatal);
        assert!(diagnostics[0].message.contains("extensionElements"));
        assert_eq!(diagnostics[0].element_id.as_deref(), Some("Process_1"));
        assert!(diagnostics[0].offset.is_some());
    }

}
