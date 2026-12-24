// ============ File: model.rs - Process graph validation and structured gateway joins ============

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use tentaflow_protocol::processes::{
    ProcessBodyModeling, ProcessCallTarget, ProcessDiagram, ProcessEscalationPathReason,
    ProcessMessageTargetSpec, ProcessModel, ProcessMultiInstanceInput, ProcessNode,
    ProcessNodeKind, ProcessRepeatSpec, ProcessRetryBackoff, ProcessRetryPolicy,
    ProcessSequenceFlow, ProcessTimerSpec, ServiceImplementation,
};

use super::human_tasks::spec::{
    check_application, check_draft_application, check_draft_fields, check_draft_work, check_work,
};
use super::human_tasks::TaskRefusal;
use crate::flow_engine::expr;
use crate::project_studio::schedules::parse_timezone;

pub const MAX_MODEL_BYTES: usize = 512 * 1024;
pub const MAX_NODES: usize = 128;
pub const MAX_SEQUENCE_FLOWS: usize = 256;
pub const MAX_VARIABLE_BYTES: usize = 256 * 1024;
pub const MAX_VARIABLE_KEYS: usize = 128;
pub const MAX_DATA_STORE_CAPACITY: i64 = 9_007_199_254_740_991;
const MAX_DI_COORDINATE: f64 = 1_000_000.0;

fn valid_manual_instructions(value: &str) -> bool {
    value.len() <= 4096 && value.chars().all(|ch| {
        matches!(ch, '\t' | '\n' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayKind {
    Parallel,
    Inclusive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayBranchExits {
    pub join_incoming_edge_id: Option<String>,
    pub terminate_end_node_ids: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayPair {
    pub kind: GatewayKind,
    pub split_node_id: String,
    pub join_node_id: Option<String>,
    pub branches: BTreeMap<String, GatewayBranchExits>,
}

pub fn scope_body<'a>(
    model: &'a ProcessModel,
    subprocess_node_ids: &[String],
) -> Result<(
    &'a [ProcessNode],
    &'a [ProcessSequenceFlow],
    &'a BTreeMap<String, serde_json::Value>,
)> {
    let mut nodes = model.nodes.as_slice();
    let mut flows = model.sequence_flows.as_slice();
    let mut variables = &model.variables;
    for node_id in subprocess_node_ids {
        let node = nodes
            .iter()
            .find(|node| node.id == *node_id)
            .with_context(|| format!("subprocess {node_id} is outside its parent body"))?;
        let ProcessNodeKind::SubProcess { body, .. } = &node.kind else {
            bail!("scope path node {node_id} is not a subprocess");
        };
        nodes = &body.nodes;
        flows = &body.sequence_flows;
        variables = &body.variables;
    }
    Ok((nodes, flows, variables))
}

pub struct SelectedProcessBody<'a> {
    pub nodes: &'a [ProcessNode],
    pub sequence_flows: &'a [ProcessSequenceFlow],
    pub variables: &'a BTreeMap<String, serde_json::Value>,
    pub diagram: &'a ProcessDiagram,
    pub modeling: Option<&'a ProcessBodyModeling>,
}

/// Body modeling for activity IO evaluation. A body that authors only CEL
/// associations carries no modeling; direct references to absent objects then
/// fail through their own association instead of rejecting the whole body.
pub(super) fn io_modeling(modeling: Option<&ProcessBodyModeling>) -> &ProcessBodyModeling {
    static EMPTY: std::sync::OnceLock<ProcessBodyModeling> = std::sync::OnceLock::new();
    modeling.unwrap_or_else(|| EMPTY.get_or_init(ProcessBodyModeling::default))
}

pub fn selected_body<'a>(
    model: &'a ProcessModel,
    process_id: &str,
    subprocess_node_ids: &[String],
) -> Result<SelectedProcessBody<'a>> {
    let mut body = if model.process_id == process_id {
        SelectedProcessBody {
            nodes: &model.nodes,
            sequence_flows: &model.sequence_flows,
            variables: &model.variables,
            diagram: &model.diagram,
            modeling: model.modeling.as_ref(),
        }
    } else {
        let process = model
            .additional_processes
            .iter()
            .find(|process| process.process_id == process_id)
            .with_context(|| format!("process {process_id} is not in the pinned model"))?;
        SelectedProcessBody {
            nodes: &process.nodes,
            sequence_flows: &process.sequence_flows,
            variables: &process.variables,
            diagram: &process.diagram,
            modeling: process.modeling.as_ref(),
        }
    };
    for node_id in subprocess_node_ids {
        let node = body
            .nodes
            .iter()
            .find(|node| node.id == *node_id)
            .with_context(|| format!("subprocess {node_id} is outside its selected parent body"))?;
        let ProcessNodeKind::SubProcess { body: child, .. } = &node.kind else {
            bail!("scope path node {node_id} is not a subprocess");
        };
        body = SelectedProcessBody {
            nodes: &child.nodes,
            sequence_flows: &child.sequence_flows,
            variables: &child.variables,
            diagram: &child.diagram,
            modeling: child.modeling.as_ref(),
        };
    }
    Ok(body)
}

fn visit_nodes<'a>(nodes: &'a [ProcessNode], result: &mut Vec<&'a ProcessNode>) {
    for node in nodes {
        result.push(node);
        if let ProcessNodeKind::SubProcess { body, .. } = &node.kind {
            visit_nodes(&body.nodes, result);
        }
    }
}

pub fn all_nodes_in_body<'a>(
    model: &'a ProcessModel,
    process_id: &str,
) -> Result<Vec<&'a ProcessNode>> {
    let body = selected_body(model, process_id, &[])?;
    let mut nodes = Vec::new();
    visit_nodes(body.nodes, &mut nodes);
    Ok(nodes)
}

pub fn all_nodes(model: &ProcessModel) -> Vec<&ProcessNode> {
    let mut nodes = Vec::new();
    visit_nodes(&model.nodes, &mut nodes);
    for process in &model.additional_processes {
        visit_nodes(&process.nodes, &mut nodes);
    }
    nodes
}

pub fn starter_model() -> ProcessModel {
    use tentaflow_protocol::processes::{ProcessDiagram, ProcessNode, ProcessSequenceFlow};
    ProcessModel {
        schema_version: 1,
        process_id: "Process_1".into(),
        nodes: vec![
            ProcessNode {
                activity_io: None,
                repeat: None,
                id: "Start_1".into(),
                name: "Start".into(),
                kind: ProcessNodeKind::Start,
            },
            ProcessNode {
                activity_io: None,
                repeat: None,
                id: "End_1".into(),
                name: "End".into(),
                kind: ProcessNodeKind::End,
            },
        ],
        sequence_flows: vec![ProcessSequenceFlow {
            call_start_node_id: None,
            id: "Flow_1".into(),
            source_id: "Start_1".into(),
            target_id: "End_1".into(),
            condition: None,
        }],
        variables: Default::default(),
        diagram: ProcessDiagram::default(),
        timer_timezone: None,
        work_calendar: None,
        calendar_pin: None,
        messages: Vec::new(),
        errors: Vec::new(),
        target_namespace: None,
        escalations: Vec::new(),
        signals: Vec::new(),
        process_name: None,
        additional_processes: Vec::new(),
        modeling: None,
        collaboration: None,
        data_stores: Vec::new(),
        fields: Vec::new(),
        application: None,
        field_rule: Default::default(),
    }
}

/// A node name is at most 256 bytes and carries neither control characters nor
/// bidirectional controls, which reorder the text around them. The designer
/// strips the same set in flows-builder/bpmn.js (`BIDI_CONTROLS`).
pub(crate) fn valid_node_name(name: &str) -> bool {
    name.len() <= 256 && !name.chars().any(|c| c.is_control() || is_bidi_control(c))
}

fn is_bidi_control(c: char) -> bool {
    matches!(u32::from(c), 0x61C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069)
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.as_bytes()[0].is_ascii_alphabetic()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn validate_declarations<'a>(model: &'a ProcessModel, ids: &mut HashSet<&'a str>) -> Result<()> {
    if let Some(namespace) = &model.target_namespace {
        ensure!(
            !namespace.is_empty()
                && namespace.len() <= 1024
                && !namespace.chars().any(char::is_whitespace)
                && !namespace.chars().any(char::is_control),
            "invalid process target namespace"
        );
        let parsed = url::Url::parse(namespace).context("invalid process target namespace")?;
        ensure!(
            !parsed.scheme().is_empty(),
            "process namespace must be absolute"
        );
    }
    ensure!(
        model.messages.len() <= 32
            && model.errors.len() <= 32
            && model.escalations.len() <= 32
            && model.signals.len() <= 32,
        "process declaration limit exceeded"
    );
    let mut names = HashSet::new();
    for message in &model.messages {
        ensure!(
            valid_id(&message.message_id) && ids.insert(message.message_id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            message.message_id
        );
        ensure!(
            !message.name.is_empty()
                && message.name.len() <= 256
                && !message.name.chars().any(char::is_control)
                && names.insert(message.name.as_str()),
            "invalid or duplicate message name: {}",
            message.name
        );
    }
    let mut codes = HashSet::new();
    for error in &model.errors {
        ensure!(
            valid_id(&error.error_id) && ids.insert(error.error_id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            error.error_id
        );
        ensure!(
            !error.name.is_empty()
                && error.name.len() <= 256
                && !error.name.chars().any(char::is_control),
            "invalid error name: {}",
            error.error_id
        );
        ensure!(
            (1..=64).contains(&error.error_code.len())
                && error
                    .error_code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric()
                        || matches!(byte, b'_' | b'.' | b':' | b'-'))
                && codes.insert(error.error_code.as_str()),
            "invalid or duplicate error code: {}",
            error.error_code
        );
    }
    let mut escalation_codes = HashSet::new();
    for escalation in &model.escalations {
        ensure!(
            valid_id(&escalation.escalation_id) && ids.insert(escalation.escalation_id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            escalation.escalation_id
        );
        ensure!(
            !escalation.name.is_empty()
                && escalation.name.len() <= 256
                && !escalation.name.chars().any(char::is_control),
            "invalid escalation name: {}",
            escalation.escalation_id
        );
        ensure!(
            (1..=64).contains(&escalation.escalation_code.len())
                && escalation
                    .escalation_code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric()
                        || matches!(byte, b'_' | b'.' | b':' | b'-'))
                && escalation_codes.insert(escalation.escalation_code.as_str()),
            "invalid or duplicate escalation code: {}",
            escalation.escalation_code
        );
    }
    if !model.signals.is_empty() {
        ensure!(
            model.target_namespace.is_some(),
            "signal declarations require an explicit target namespace"
        );
    }
    for signal in &model.signals {
        ensure!(
            valid_id(&signal.signal_id) && ids.insert(signal.signal_id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            signal.signal_id
        );
        ensure!(
            signal.namespace_uri == model.target_namespace.as_deref().unwrap_or_default(),
            "signal {} namespace differs from the process target namespace",
            signal.signal_id
        );
        ensure!(
            !signal.name.is_empty()
                && signal.name.len() <= 256
                && !signal.name.chars().any(char::is_control),
            "invalid signal name: {}",
            signal.signal_id
        );
    }
    Ok(())
}

fn validate_expression(expression: &str, context: &str, required: bool) -> Result<()> {
    if expression.is_empty() && !required {
        return Ok(());
    }
    ensure!(
        !expression.is_empty() && expression.len() <= 4096,
        "invalid {context} length"
    );
    expr::validate_syntax(expression, None).with_context(|| context.to_string())
}

fn validate_message_target(target: &ProcessMessageTargetSpec, complete: bool) -> Result<()> {
    match target {
        ProcessMessageTargetSpec::Start {
            definition_id,
            process_id,
            start_node_id,
        } => {
            if complete || !definition_id.is_empty() {
                uuid::Uuid::parse_str(definition_id)
                    .context("invalid message start target definition")?;
            }
            if let Some(process_id) = process_id {
                ensure!(
                    valid_id(process_id),
                    "invalid message start target process ID"
                );
            }
            if let Some(start_node_id) = start_node_id {
                ensure!(
                    valid_id(start_node_id),
                    "invalid message start target node ID"
                );
                ensure!(
                    process_id.is_some(),
                    "message start target node requires a process ID"
                );
            }
        }
        ProcessMessageTargetSpec::Catch {
            definition_id,
            instance_id_expression,
            subscription_id_expression,
        } => {
            if complete || !definition_id.is_empty() {
                uuid::Uuid::parse_str(definition_id)
                    .context("invalid message catch target definition")?;
            }
            ensure!(
                subscription_id_expression.is_none() || instance_id_expression.is_some(),
                "subscription target requires an instance expression"
            );
            if let Some(expression) = instance_id_expression {
                validate_expression(expression, "message target instance expression", complete)?;
            }
            if let Some(expression) = subscription_id_expression {
                validate_expression(
                    expression,
                    "message target subscription expression",
                    complete,
                )?;
            }
        }
    }
    Ok(())
}

pub fn validate_timer_spec(spec: &ProcessTimerSpec, is_start: bool) -> Result<()> {
    match spec {
        ProcessTimerSpec::Date { at } => {
            let parsed = chrono::DateTime::parse_from_rfc3339(at)
                .with_context(|| format!("timer date must be RFC3339 with an offset: {at}"))?;
            let fractional_digits = at
                .split_once('.')
                .map(|(_, fraction)| {
                    fraction
                        .chars()
                        .take_while(|character| character.is_ascii_digit())
                        .count()
                })
                .unwrap_or(0);
            ensure!(
                fractional_digits <= 3 && parsed.timestamp_subsec_nanos() % 1_000_000 == 0,
                "timer date precision must be milliseconds or coarser"
            );
        }
        ProcessTimerSpec::Duration { seconds } => ensure!(
            (1..=31_536_000).contains(seconds),
            "timer duration must be 1..=31536000 seconds"
        ),
        ProcessTimerSpec::Cycle {
            seconds,
            total_firings,
        } => {
            ensure!(
                is_start,
                "repeating timer is only supported as a start event"
            );
            ensure!(
                (300..=31_536_000).contains(seconds),
                "timer cycle must be 300..=31536000 seconds"
            );
            ensure!(
                total_firings.is_none_or(|count| count > 0),
                "timer firing count must be positive"
            );
        }
        ProcessTimerSpec::Daily {
            hour,
            minute,
            total_firings,
        } => {
            ensure!(
                is_start,
                "repeating timer is only supported as a start event"
            );
            ensure!(*hour < 24 && *minute < 60, "invalid timer daily clock time");
            ensure!(
                total_firings.is_none_or(|count| count > 0),
                "timer firing count must be positive"
            );
        }
        ProcessTimerSpec::WorkingDuration { seconds } => ensure!(
            (1..=31_536_000).contains(seconds),
            "working timer duration must be 1..=31536000 seconds"
        ),
    }
    Ok(())
}

fn validate_timer_model(model: &ProcessModel) -> Result<()> {
    let has_timer = validate_timer_nodes(&model.nodes, model.work_calendar.is_some())?;
    if let Some(calendar) = &model.work_calendar {
        super::calendar::validate_work_calendar(calendar)?;
        let bytes = serde_json::to_vec(&serde_json::json!({
            "work_calendar": calendar,
            "calendar_pin": &model.calendar_pin,
        }))?;
        ensure!(
            bytes.len() <= 128 * 1024,
            "process calendar and pin exceed 128 KiB"
        );
    }
    super::calendar::calendar_pin_state(model)?;
    if has_timer || model.work_calendar.is_some() {
        let timezone = model
            .timer_timezone
            .as_deref()
            .context("timed process or calendar requires an explicit IANA timezone")?;
        ensure!(
            !timezone.is_empty() && timezone.trim() == timezone,
            "timer timezone must be a nonempty IANA name"
        );
        parse_timezone(timezone)?;
    } else {
        ensure!(
            model.timer_timezone.is_none(),
            "timerless process cannot declare a timer timezone"
        );
    }
    Ok(())
}

fn validate_timer_nodes(nodes: &[ProcessNode], has_calendar: bool) -> Result<bool> {
    let mut has_timer = false;
    for node in nodes {
        match &node.kind {
            ProcessNodeKind::TimerStart { timer } => {
                validate_timer_spec(timer, true)
                    .with_context(|| format!("timer start {}", node.id))?;
                if matches!(timer, ProcessTimerSpec::WorkingDuration { .. }) {
                    ensure!(has_calendar, "working timer requires a configured calendar");
                }
                has_timer = true;
            }
            ProcessNodeKind::TimerCatch { timer }
            | ProcessNodeKind::BoundaryTimer { timer, .. } => {
                validate_timer_spec(timer, false)
                    .with_context(|| format!("timer event {}", node.id))?;
                if matches!(timer, ProcessTimerSpec::WorkingDuration { .. }) {
                    ensure!(has_calendar, "working timer requires a configured calendar");
                }
                has_timer = true;
            }
            ProcessNodeKind::SubProcess { body, .. } => {
                has_timer |= validate_timer_nodes(&body.nodes, has_calendar)?;
            }
            _ => {}
        }
    }
    Ok(has_timer)
}

pub fn validate_variables(value: &serde_json::Value) -> Result<()> {
    let object = value
        .as_object()
        .context("process variables must be an object")?;
    ensure!(
        object.len() <= MAX_VARIABLE_KEYS,
        "too many process variables"
    );
    ensure!(
        serde_json::to_vec(value)?.len() <= MAX_VARIABLE_BYTES,
        "process variables exceed 256 KiB"
    );
    ensure!(
        object.keys().all(|key| valid_id(key)),
        "invalid process variable name"
    );
    Ok(())
}

fn validate_repeat(
    node: &ProcessNode,
    variables: &BTreeMap<String, serde_json::Value>,
    complete: bool,
) -> Result<()> {
    let Some(spec) = &node.repeat else {
        return Ok(());
    };
    let output_mapping = match &node.kind {
        ProcessNodeKind::UserTask { output_mapping, .. }
        | ProcessNodeKind::ServiceTask { output_mapping, .. }
        | ProcessNodeKind::ReceiveTask { output_mapping, .. }
        | ProcessNodeKind::SubProcess { output_mapping, .. }
        | ProcessNodeKind::ScriptTask { output_mapping, .. } => Some(output_mapping),
        ProcessNodeKind::CallActivity(call) => Some(&call.output_mapping),
        ProcessNodeKind::ManualTask { .. } | ProcessNodeKind::SendTask { .. } => None,
        _ => bail!("repeat on {} requires a supported activity", node.id),
    };
    let output_variable = match spec {
        ProcessRepeatSpec::MultiInstance {
            input,
            output_collection_variable,
            ..
        } => {
            if complete && matches!(node.kind, ProcessNodeKind::ScriptTask { .. }) {
                ensure!(
                    output_mapping.is_some_and(BTreeMap::is_empty),
                    "repeat {} ScriptTask MI requires empty output mapping",
                    node.id
                );
            }
            match input {
                ProcessMultiInstanceInput::Cardinality { count } => {
                    ensure!(*count <= 16, "repeat {} cardinality exceeds 16", node.id);
                }
                ProcessMultiInstanceInput::CollectionExpression { expression } => {
                    validate_expression(
                        expression,
                        &format!("repeat {} collection expression", node.id),
                        complete,
                    )?;
                }
            }
            output_collection_variable
        }
        ProcessRepeatSpec::StructuredLoop {
            condition,
            max_iterations,
            output_collection_variable,
            ..
        } => {
            ensure!(
                (1..=32).contains(max_iterations),
                "repeat {} loop maximum outside 1..=32",
                node.id
            );
            validate_expression(
                condition,
                &format!("repeat {} loop condition", node.id),
                complete,
            )?;
            output_collection_variable
        }
    };
    if complete || !output_variable.is_empty() {
        ensure!(
            valid_id(output_variable),
            "repeat {} has invalid output collection variable",
            node.id
        );
        ensure!(
            !output_mapping.is_some_and(|mapping| mapping.contains_key(output_variable)),
            "repeat {} output collection conflicts with task mapping",
            node.id
        );
        if complete {
            ensure!(
                variables.contains_key(output_variable),
                "repeat {} output collection variable is undeclared",
                node.id
            );
        }
    }
    Ok(())
}

/// Stable code of the refusal to publish (or run) a service task that an
/// import left without an implementation.
pub const UNBOUND_IMPLEMENTATION: &str = "UNBOUND_IMPLEMENTATION";

/// Longest foreign form an unbound step remembers; it is a hint for the person
/// who picks the real implementation, not data to run.
pub const MAX_UNBOUND_ORIGIN_BYTES: usize = 512;

pub fn validate_draft(model: &ProcessModel) -> Result<()> {
    ensure!(
        model.schema_version == 1 && valid_id(&model.process_id),
        "invalid process model identity"
    );
    ensure!(
        model.additional_processes.len() <= 15,
        "too many executable process bodies"
    );
    ensure!(
        serde_json::to_vec(model)?.len() <= MAX_MODEL_BYTES,
        "process draft exceeds 512 KiB"
    );
    validate_timer_model(model)?;
    let mut all_ids = HashSet::from([model.process_id.as_str()]);
    validate_declarations(model, &mut all_ids)?;
    let mut data_stores = HashSet::new();
    for store in &model.data_stores {
        ensure!(
            valid_id(&store.id) && all_ids.insert(store.id.as_str()),
            "invalid or duplicate data store ID: {}",
            store.id
        );
        ensure!(
            store.name.as_deref().is_none_or(|name| name.len() <= 256
                && !name.chars().any(char::is_control)),
            "invalid data store name"
        );
        ensure!(store.capacity.is_none_or(|capacity| (0..=MAX_DATA_STORE_CAPACITY).contains(&capacity)),
            "invalid data store capacity");
        data_stores.insert(store.id.as_str());
    }
    check_draft_fields(&model.fields)?;
    check_draft_application(model)?;
    let mut node_count = 0;
    let mut flow_count = 0;
    validate_draft_body(
        &model.nodes,
        &model.sequence_flows,
        &model.variables,
        &model.diagram,
        model.modeling.as_ref(),
        &data_stores,
        0,
        &mut all_ids,
        &mut node_count,
        &mut flow_count,
    )?;
    if let Some(name) = &model.process_name {
        ensure!(
            name.len() <= 256 && !name.chars().any(char::is_control),
            "invalid primary process name"
        );
    }
    for process in &model.additional_processes {
        ensure!(
            valid_id(&process.process_id) && all_ids.insert(process.process_id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            process.process_id
        );
        if let Some(name) = &process.process_name {
            ensure!(
                name.len() <= 256 && !name.chars().any(char::is_control),
                "invalid additional process name"
            );
        }
        let mut body_model = model.clone();
        body_model.nodes = process.nodes.clone();
        body_model.timer_timezone = process.timer_timezone.clone();
        body_model.work_calendar = process.work_calendar.clone();
        body_model.calendar_pin = process.calendar_pin.clone();
        validate_timer_model(&body_model)?;
        validate_draft_body(
            &process.nodes,
            &process.sequence_flows,
            &process.variables,
            &process.diagram,
            process.modeling.as_ref(),
            &data_stores,
            0,
            &mut all_ids,
            &mut node_count,
            &mut flow_count,
        )
        .with_context(|| format!("process {}", process.process_id))?;
    }
    validate_escalation_prefixes(&model.nodes, &model.sequence_flows, false)?;
    for process in &model.additional_processes {
        validate_escalation_prefixes(&process.nodes, &process.sequence_flows, false)?;
    }
    validate_collaboration(model, &mut all_ids)?;
    Ok(())
}

/// The step a refusal is about, for a message the client can point at.
pub(super) fn at_node(refusal: TaskRefusal, node: &ProcessNode) -> TaskRefusal {
    refusal.with("node_id", node.id.clone()).with("node", node.name.clone())
}

fn validate_draft_body<'a>(
    nodes: &'a [ProcessNode],
    flows: &'a [ProcessSequenceFlow],
    variables: &BTreeMap<String, serde_json::Value>,
    diagram: &'a ProcessDiagram,
    modeling: Option<&'a ProcessBodyModeling>,
    data_stores: &HashSet<&str>,
    depth: usize,
    all_ids: &mut HashSet<&'a str>,
    node_count: &mut usize,
    flow_count: &mut usize,
) -> Result<()> {
    ensure!(depth <= 3, "embedded subprocess depth exceeds three levels");
    *node_count += nodes.len();
    *flow_count += flows.len();
    ensure!(
        *node_count <= MAX_NODES && *flow_count <= MAX_SEQUENCE_FLOWS,
        "process draft exceeds whole-tree graph limits"
    );
    validate_variables(&serde_json::to_value(variables)?)?;
    for node in nodes {
        ensure!(
            valid_id(&node.id) && all_ids.insert(node.id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            node.id
        );
        ensure!(
            valid_node_name(&node.name),
            "invalid node name"
        );
        validate_repeat(node, variables, false)?;
        if let ProcessNodeKind::LinkThrow { definition }
        | ProcessNodeKind::LinkCatch { definition } = &node.kind
        {
            ensure!(
                node.repeat.is_none()
                    && valid_id(&definition.id)
                    && all_ids.insert(definition.id.as_str())
                    && definition.name.len() <= 256
                    && !definition.name.chars().any(char::is_control),
                "invalid or duplicate Link event definition at {}",
                node.id
            );
        }
        validate_activity_io(node, modeling, variables, all_ids, false)?;
        match &node.kind {
            ProcessNodeKind::ManualTask {
                assignee_user_id,
                instructions,
            } => {
                ensure!(
                    valid_manual_instructions(instructions),
                    "manual task {} has invalid instructions",
                    node.id
                );
                ensure!(
                    assignee_user_id
                        .as_ref()
                        .map_or(true, |user| !user.is_empty()),
                    "manual task {} has empty assignee",
                    node.id
                );
            }
            ProcessNodeKind::ScriptTask {
                script,
                output_mapping,
            } => {
                ensure!(
                    script.len() <= 4096,
                    "script task {} expression is too long",
                    node.id
                );
                if !script.is_empty() {
                    expr::validate_script_profile(script)
                        .with_context(|| format!("script task {} expression", node.id))?;
                }
                validate_mapping(output_mapping, true)?;
            }
            ProcessNodeKind::ServiceTask {
                input_mapping,
                output_mapping,
                verification,
                timeout_seconds,
                result_expression,
                implementation,
                flow_id,
                retry,
                ..
            } => {
                validate_retry_policy(&node.id, retry.as_ref())?;
                if let ServiceImplementation::Unbound { origin } = implementation {
                    ensure!(
                        flow_id.is_empty()
                            && !origin.is_empty()
                            && origin.len() <= MAX_UNBOUND_ORIGIN_BYTES
                            && !origin.chars().any(char::is_control),
                        "service task {} has an invalid unbound origin",
                        node.id
                    );
                }
                let max_timeout = service_timeout_ceiling(implementation);
                ensure!(
                    (1..=max_timeout).contains(timeout_seconds),
                    "service task {} timeout is outside 1..={max_timeout} seconds",
                    node.id
                );
                validate_mapping(input_mapping, false)?;
                validate_mapping(output_mapping, false)?;
                if let tentaflow_protocol::processes::ActivityVerification::Condition {
                    expression,
                } = verification
                {
                    expr::validate_syntax(expression, None)?;
                }
                validate_verification(
                    &node.id,
                    verification,
                    implementation,
                    &implementation.source_ref(flow_id),
                    false,
                )?;
                if let Some(expression) = result_expression {
                    validate_expression(expression, "service result expression", false)?;
                }
            }
            ProcessNodeKind::UserTask { output_mapping, work, .. } => {
                validate_mapping(output_mapping, false)?;
                if let Some(work) = work {
                    check_draft_work(work).map_err(|refusal| at_node(refusal, node))?;
                }
            }
            ProcessNodeKind::BoundaryEscalation { output_mapping, .. }
            | ProcessNodeKind::MessageStart { output_mapping, .. }
            | ProcessNodeKind::BoundaryError { output_mapping, .. } => {
                validate_mapping(output_mapping, false)?
            }
            ProcessNodeKind::MessageCatch {
                correlation_expression,
                output_mapping,
                ..
            }
            | ProcessNodeKind::ReceiveTask {
                correlation_expression,
                output_mapping,
                ..
            }
            | ProcessNodeKind::BoundaryMessage {
                correlation_expression,
                output_mapping,
                ..
            } => {
                validate_expression(
                    correlation_expression,
                    "message correlation expression",
                    false,
                )?;
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::SignalCatch { output_mapping, .. } => {
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::SignalThrow {
                payload_expression,
                ttl_seconds,
                ..
            } => {
                validate_expression(payload_expression, "signal payload expression", false)?;
                ensure!(
                    (1..=604_800).contains(ttl_seconds),
                    "signal TTL outside 1..=604800 seconds"
                );
            }
            ProcessNodeKind::MessageThrow {
                target,
                correlation_expression,
                payload_expression,
                ttl_seconds,
                ..
            }
            | ProcessNodeKind::SendTask {
                target,
                correlation_expression,
                payload_expression,
                ttl_seconds,
                ..
            } => {
                validate_message_target(target, false)?;
                validate_expression(
                    correlation_expression,
                    "message correlation expression",
                    false,
                )?;
                validate_expression(payload_expression, "message payload expression", false)?;
                ensure!(
                    (1..=604_800).contains(ttl_seconds),
                    "message TTL outside 1..=604800 seconds"
                );
            }
            ProcessNodeKind::SubProcess {
                body,
                input_mapping,
                output_mapping,
            } => {
                validate_mapping(input_mapping, false)?;
                validate_mapping(output_mapping, false)?;
                validate_draft_body(
                    &body.nodes,
                    &body.sequence_flows,
                    &body.variables,
                    &body.diagram,
                    body.modeling.as_ref(),
                    data_stores,
                    depth + 1,
                    all_ids,
                    node_count,
                    flow_count,
                )?;
            }
            ProcessNodeKind::CallActivity(call) => {
                let called_element = match &call.target {
                    ProcessCallTarget::PublishedBody {
                        definition_id,
                        version,
                        called_element,
                    } => {
                        if !definition_id.is_empty() {
                            uuid::Uuid::parse_str(definition_id).with_context(|| {
                                format!("call activity {} has invalid target definition", node.id)
                            })?;
                        }
                        ensure!(
                            *version == 0 || !definition_id.is_empty(),
                            "call activity {} has a version without a target",
                            node.id
                        );
                        called_element
                    }
                    ProcessCallTarget::LocalBody { called_element } => called_element,
                };
                if !called_element.namespace_uri.is_empty() {
                    ensure!(
                        called_element.namespace_uri.len() <= 1024
                            && !called_element
                                .namespace_uri
                                .chars()
                                .any(char::is_whitespace)
                            && !called_element.namespace_uri.chars().any(char::is_control),
                        "call activity {} has invalid namespace",
                        node.id
                    );
                    url::Url::parse(&called_element.namespace_uri).with_context(|| {
                        format!("call activity {} has invalid namespace", node.id)
                    })?;
                }
                ensure!(
                    called_element.process_id.is_empty() || valid_id(&called_element.process_id),
                    "call activity {} has invalid process ID",
                    node.id
                );
                validate_mapping(&call.input_mapping, false)?;
                validate_mapping(&call.output_mapping, false)?;
            }
            _ => {}
        }
        if depth > 0 {
            ensure!(
                !matches!(
                    node.kind,
                    ProcessNodeKind::TimerStart { .. } | ProcessNodeKind::MessageStart { .. }
                ),
                "timer and message starts are root-only: {}",
                node.id
            );
        }
    }
    for node in nodes {
        if let Some(attached_to_id) = match &node.kind {
            ProcessNodeKind::BoundaryTimer { attached_to_id, .. }
            | ProcessNodeKind::BoundaryMessage { attached_to_id, .. }
            | ProcessNodeKind::BoundaryError { attached_to_id, .. }
            | ProcessNodeKind::BoundaryEscalation { attached_to_id, .. } => Some(attached_to_id),
            _ => None,
        } {
            if let Some(attached) = nodes
                .iter()
                .find(|attached| attached.id == *attached_to_id && attached.repeat.is_some())
            {
                let supported = matches!(
                    node.kind,
                    ProcessNodeKind::BoundaryTimer { .. } | ProcessNodeKind::BoundaryMessage { .. }
                ) || matches!(node.kind, ProcessNodeKind::BoundaryError { .. })
                    && matches!(
                        attached.kind,
                        ProcessNodeKind::ServiceTask { .. }
                            | ProcessNodeKind::SubProcess { .. }
                            | ProcessNodeKind::CallActivity(..)
                    )
                    || matches!(node.kind, ProcessNodeKind::BoundaryEscalation { .. })
                        && matches!(attached.kind, ProcessNodeKind::ServiceTask { .. });
                ensure!(
                    supported,
                    "repeat {} has an unsupported boundary event",
                    attached_to_id
                );
            }
        }
    }
    let mut flow_ids = HashSet::new();
    for flow in flows {
        ensure!(
            valid_id(&flow.id)
                && flow_ids.insert(flow.id.as_str())
                && all_ids.insert(flow.id.as_str()),
            "invalid or duplicate BPMN ID: {}",
            flow.id
        );
        if let Some(expression) = &flow.condition {
            validate_expression(expression, "sequence flow condition", true)?;
        }
    }
    let node_map = nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    validate_diagram(diagram, nodes, flows, &node_map, &flow_ids)?;
    validate_modeling(modeling, diagram, nodes, variables, data_stores, all_ids)
}

/// Publication-grade validation: the model must be runnable as it stands.
pub fn validate_model(model: &ProcessModel) -> Result<()> {
    validate_model_policy(model, false)
}

/// Validation for XML exchange: as [`validate_model`], except that a service
/// task left without an implementation by an import is accepted, so a draft
/// can be exported and read back. Publication still goes through
/// [`validate_model`].
pub fn validate_interchange_model(model: &ProcessModel) -> Result<()> {
    validate_model_policy(model, true)
}

fn validate_model_policy(model: &ProcessModel, allow_unbound: bool) -> Result<()> {
    validate_draft(model)?;
    // An imported or exported process may still wait for its choices, the same
    // way its service steps may be unbound.
    if !allow_unbound {
        check_application(model)?;
        for node in all_nodes(model) {
            if let ProcessNodeKind::UserTask { work: Some(work), output_mapping, .. } = &node.kind {
                check_work(work, model, output_mapping)
                    .map_err(|refusal| at_node(refusal, node))?;
            }
        }
    }
    let message_ids: HashSet<_> = model
        .messages
        .iter()
        .map(|message| message.message_id.as_str())
        .collect();
    let error_ids: HashSet<_> = model
        .errors
        .iter()
        .map(|error| error.error_id.as_str())
        .collect();
    let escalation_ids: HashSet<_> = model
        .escalations
        .iter()
        .map(|escalation| escalation.escalation_id.as_str())
        .collect();
    let signal_ids: HashSet<_> = model
        .signals
        .iter()
        .map(|signal| signal.signal_id.as_str())
        .collect();
    let mut used_messages = HashSet::new();
    let mut used_errors = HashSet::new();
    let mut used_escalations = HashSet::new();
    let mut used_signals = HashSet::new();
    validate_body(
        &model.nodes,
        &model.sequence_flows,
        &model.diagram,
        &model.variables,
        0,
        &message_ids,
        &error_ids,
        &escalation_ids,
        &signal_ids,
        &mut used_messages,
        &mut used_errors,
        &mut used_escalations,
        &mut used_signals,
        allow_unbound,
    )?;
    validate_complete_io(&model.nodes, model.modeling.as_ref(), &model.variables)?;
    for process in &model.additional_processes {
        validate_body(
            &process.nodes,
            &process.sequence_flows,
            &process.diagram,
            &process.variables,
            0,
            &message_ids,
            &error_ids,
            &escalation_ids,
            &signal_ids,
            &mut used_messages,
            &mut used_errors,
            &mut used_escalations,
            &mut used_signals,
            allow_unbound,
        )
        .with_context(|| format!("process {}", process.process_id))?;
        validate_complete_io(
            &process.nodes,
            process.modeling.as_ref(),
            &process.variables,
        )?;
    }
    validate_local_calls(model)?;
    ensure!(
        message_ids == used_messages,
        "unreferenced message declaration"
    );
    ensure!(error_ids == used_errors, "unreferenced error declaration");
    ensure!(
        escalation_ids == used_escalations,
        "unreferenced escalation declaration"
    );
    ensure!(
        signal_ids == used_signals,
        "unreferenced signal declaration"
    );
    Ok(())
}

fn validate_local_calls(model: &ProcessModel) -> Result<()> {
    let namespace = model
        .target_namespace
        .as_deref()
        .unwrap_or("https://tentaflow.app/bpmn/1");
    let mut local_edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for process_id in std::iter::once(model.process_id.as_str()).chain(
        model
            .additional_processes
            .iter()
            .map(|process| process.process_id.as_str()),
    ) {
        let mut paths = vec![Vec::<String>::new()];
        while let Some(path) = paths.pop() {
            let body = selected_body(model, process_id, &path)?;
            for node in body.nodes {
                if matches!(node.kind, ProcessNodeKind::SubProcess { .. }) {
                    let mut child = path.clone();
                    child.push(node.id.clone());
                    paths.push(child);
                }
                let ProcessNodeKind::CallActivity(call) = &node.kind else {
                    continue;
                };
                if let ProcessCallTarget::LocalBody { called_element } = &call.target {
                    ensure!(
                        called_element.namespace_uri == namespace,
                        "local call {} must target this document namespace",
                        node.id
                    );
                    selected_body(model, &called_element.process_id, &[])
                        .with_context(|| format!("local call {} has no target body", node.id))?;
                    local_edges
                        .entry(process_id)
                        .or_default()
                        .push(&called_element.process_id);
                }
                let incoming: Vec<_> = body
                    .sequence_flows
                    .iter()
                    .filter(|flow| flow.target_id == node.id)
                    .collect();
                if let ProcessCallTarget::LocalBody { called_element } = &call.target {
                    let target = selected_body(model, &called_element.process_id, &[])?;
                    let none_starts = target
                        .nodes
                        .iter()
                        .filter(|start| matches!(start.kind, ProcessNodeKind::Start))
                        .count();
                    if none_starts > 1 {
                        ensure!(
                            incoming
                                .iter()
                                .all(|flow| flow.call_start_node_id.is_some()),
                            "local call {} requires an exact Start for each incoming flow",
                            node.id
                        );
                    }
                }
                for flow in incoming {
                    if let Some(start_id) = &flow.call_start_node_id {
                        let ProcessCallTarget::LocalBody { called_element } = &call.target else {
                            continue;
                        };
                        let target = selected_body(model, &called_element.process_id, &[])?;
                        ensure!(
                            target.nodes.iter().any(|start| start.id == *start_id
                                && matches!(start.kind, ProcessNodeKind::Start)),
                            "call flow {} names no None Start in its pinned local body",
                            flow.id
                        );
                    }
                }
            }
            for flow in body.sequence_flows {
                if flow.call_start_node_id.is_some() {
                    ensure!(
                        body.nodes.iter().any(|node| node.id == flow.target_id
                            && matches!(node.kind, ProcessNodeKind::CallActivity(..))),
                        "sequence flow {} has a Call Start selector outside a CallActivity",
                        flow.id
                    );
                }
            }
        }
    }
    for origin in local_edges.keys().copied() {
        let mut visited = HashSet::new();
        let mut pending = vec![origin];
        while let Some(process_id) = pending.pop() {
            for target in local_edges.get(process_id).into_iter().flatten() {
                ensure!(*target != origin, "local Call body cycle reaches {origin}");
                if visited.insert(*target) {
                    pending.push(*target);
                }
            }
        }
    }
    Ok(())
}

fn validate_complete_io(
    nodes: &[ProcessNode],
    modeling: Option<&ProcessBodyModeling>,
    variables: &BTreeMap<String, serde_json::Value>,
) -> Result<()> {
    for node in nodes {
        let mut ids = HashSet::new();
        validate_activity_io(node, modeling, variables, &mut ids, true)?;
        if let ProcessNodeKind::SubProcess { body, .. } = &node.kind {
            validate_complete_io(&body.nodes, body.modeling.as_ref(), &body.variables)?;
        }
    }
    Ok(())
}

pub fn link_pairs<'a>(nodes: &'a [ProcessNode]) -> Result<HashMap<&'a str, &'a str>> {
    let mut catches = HashMap::new();
    let mut throws: HashMap<&str, Vec<(&str, &str, Option<&str>)>> = HashMap::new();
    for node in nodes {
        match &node.kind {
            ProcessNodeKind::LinkCatch { definition } => {
                ensure!(!definition.name.is_empty(),
                    "Link Catch {} requires a name", node.id);
                ensure!(definition.target_ref.is_none(),
                    "Link Catch {} cannot name a target", node.id);
                ensure!(catches.insert(definition.name.as_str(),
                    (node.id.as_str(), definition.id.as_str(), definition.source_refs.as_slice())).is_none(),
                    "duplicate Link Catch name {} in one body", definition.name);
            }
            ProcessNodeKind::LinkThrow { definition } => {
                ensure!(!definition.name.is_empty(),
                    "Link Throw {} requires a name", node.id);
                ensure!(definition.source_refs.is_empty(),
                    "Link Throw {} cannot name sources", node.id);
                throws.entry(&definition.name).or_default().push((
                    &node.id, &definition.id, definition.target_ref.as_deref()));
            }
            _ => {}
        }
    }
    let mut pairs = HashMap::new();
    for (name, sources) in &throws {
        let (catch_id, catch_definition, declared_sources) = catches.get(name)
            .with_context(|| format!("Link Throw {name} has no Catch in its body"))?;
        let actual_sources = sources.iter().map(|(_, id, _)| *id).collect::<HashSet<_>>();
        if !declared_sources.is_empty() {
            ensure!(declared_sources.iter().map(String::as_str).collect::<HashSet<_>>()
                == actual_sources && declared_sources.len() == sources.len(),
                "Link Catch {catch_id} source references differ from its Throws");
        }
        for (throw_id, _, target) in sources {
            ensure!(target.is_none_or(|id| id == *catch_definition),
                "Link Throw {throw_id} target differs from its Catch");
            pairs.insert(*throw_id, *catch_id);
        }
    }
    for (name, (catch_id, _, _)) in catches {
        ensure!(throws.contains_key(name),
            "Link Catch {catch_id} has no Throw in its body");
    }
    Ok(pairs)
}

fn validate_body<'a>(
    graph_nodes: &'a [ProcessNode],
    graph_flows: &'a [ProcessSequenceFlow],
    diagram: &ProcessDiagram,
    variables: &BTreeMap<String, serde_json::Value>,
    depth: usize,
    message_ids: &HashSet<&str>,
    error_ids: &HashSet<&str>,
    escalation_ids: &HashSet<&str>,
    signal_ids: &HashSet<&str>,
    used_messages: &mut HashSet<&'a str>,
    used_errors: &mut HashSet<&'a str>,
    used_escalations: &mut HashSet<&'a str>,
    used_signals: &mut HashSet<&'a str>,
    allow_unbound: bool,
) -> Result<()> {
    ensure!(
        !graph_nodes.is_empty() && !graph_flows.is_empty(),
        "process body requires nodes and sequence flows"
    );
    let mut nodes = HashMap::new();
    let mut boundary_error_handlers = HashSet::new();
    let mut boundary_escalation_handlers = HashSet::new();
    for node in graph_nodes {
        ensure!(valid_id(&node.id), "invalid node ID: {}", node.id);
        ensure!(
            valid_node_name(&node.name),
            "invalid node name: {}",
            node.id
        );
        ensure!(
            nodes.insert(node.id.as_str(), node).is_none(),
            "duplicate node ID: {}",
            node.id
        );
        validate_repeat(node, variables, true)?;
        match &node.kind {
            ProcessNodeKind::ManualTask {
                assignee_user_id,
                instructions,
            } => {
                ensure!(
                    !instructions.is_empty(),
                    "manual task {} requires instructions",
                    node.id
                );
                ensure!(
                    valid_manual_instructions(instructions),
                    "manual task {} has invalid instructions",
                    node.id
                );
                ensure!(
                    assignee_user_id
                        .as_ref()
                        .map_or(true, |user| !user.is_empty()),
                    "manual task {} has empty assignee",
                    node.id
                );
            }
            ProcessNodeKind::ScriptTask {
                script,
                output_mapping,
            } => {
                ensure!(
                    !script.is_empty(),
                    "script task {} requires an expression",
                    node.id
                );
                ensure!(
                    script.len() <= 4096,
                    "script task {} expression is too long",
                    node.id
                );
                expr::validate_script_profile(script)
                    .with_context(|| format!("script task {} expression", node.id))?;
                validate_mapping(output_mapping, true)?;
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
                validate_retry_policy(&node.id, retry.as_ref())?;
                match implementation {
                    ServiceImplementation::Flow => {
                        ensure!(!flow_id.is_empty(), "service task {} lacks a flow", node.id);
                        // `tool:` and `block:` are the reserved prefixes of the
                        // other implementations' references.
                        ensure!(
                            !flow_id.starts_with("tool:"),
                            "service task {} names a flow with a reserved tool: prefix",
                            node.id
                        );
                        ensure!(
                            !flow_id.starts_with("block:"),
                            "service task {} names a flow with a reserved block: prefix",
                            node.id
                        );
                        ensure!(
                            !flow_id.starts_with("agent:"),
                            "service task {} names a flow with a reserved agent: prefix",
                            node.id
                        );
                    }
                    ServiceImplementation::AddonTool { addon_id, tool_name } => {
                        ensure!(
                            flow_id.is_empty(),
                            "service task {} runs an addon tool and must not name a flow",
                            node.id
                        );
                        validate_tool_identifier(addon_id, "addon id", &node.id)?;
                        validate_tool_identifier(tool_name, "tool name", &node.id)?;
                    }
                    ServiceImplementation::Block { node_type, config } => {
                        ensure!(
                            flow_id.is_empty(),
                            "service task {} runs a block and must not name a flow",
                            node.id
                        );
                        super::blocks::validate_block(node_type, config)
                            .map_err(|error| anyhow::anyhow!("service task {}: {error}", node.id))?;
                        ensure!(
                            input_mapping.contains_key("payload"),
                            "service task {} runs a block and must map its payload",
                            node.id
                        );
                    }
                    ServiceImplementation::Agent { .. } => {
                        ensure!(
                            flow_id.is_empty(),
                            "service task {} runs an agent and must not name a flow",
                            node.id
                        );
                        ensure!(
                            result_expression.is_none(),
                            "service task {} runs an agent whose result comes from its \
                             completion report, not from a result expression",
                            node.id
                        );
                        validate_agent_implementation(implementation, &node.id)?;
                    }
                    ServiceImplementation::Unbound { origin } => ensure!(
                        allow_unbound,
                        "{UNBOUND_IMPLEMENTATION}: service task {} has no implementation yet \
                         (imported as {origin}); choose a flow, tool, block or agent before \
                         publishing",
                        node.id
                    ),
                }
                let max_timeout = service_timeout_ceiling(implementation);
                ensure!(
                    (1..=max_timeout).contains(timeout_seconds),
                    "service task {} timeout is outside 1..={max_timeout} seconds",
                    node.id
                );
                validate_mapping(input_mapping, false)?;
                validate_mapping(output_mapping, false)?;
                if let tentaflow_protocol::processes::ActivityVerification::Condition {
                    expression,
                } = verification
                {
                    expr::validate_syntax(expression, None)
                        .with_context(|| format!("service task {} verification", node.id))?;
                }
                validate_verification(
                    &node.id,
                    verification,
                    implementation,
                    &implementation.source_ref(flow_id),
                    true,
                )?;
                if let Some(expression) = result_expression {
                    validate_expression(expression, "service result expression", true)?;
                }
            }
            ProcessNodeKind::UserTask {
                assignee_user_id,
                output_mapping,
                work,
            } => {
                if let Some(user_id) = assignee_user_id {
                    ensure!(
                        !user_id.is_empty(),
                        "user task {} has empty assignee",
                        node.id
                    );
                }
                // The rule and the form decide what an assignee and activity
                // inputs would decide too; two answers would contradict.
                ensure!(
                    work.is_none() || (assignee_user_id.is_none() && node.activity_io.is_none()),
                    "user task {} has both people settings and an assignee or activity inputs",
                    node.id
                );
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::MessageStart {
                message_ref,
                output_mapping,
            } => {
                ensure!(
                    message_ids.contains(message_ref.as_str()),
                    "message start {} references an unknown declaration",
                    node.id
                );
                used_messages.insert(message_ref.as_str());
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::MessageCatch {
                message_ref,
                correlation_expression,
                output_mapping,
            }
            | ProcessNodeKind::ReceiveTask {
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
                ensure!(
                    message_ids.contains(message_ref.as_str()),
                    "message event {} references an unknown declaration",
                    node.id
                );
                used_messages.insert(message_ref.as_str());
                validate_expression(
                    correlation_expression,
                    "message correlation expression",
                    true,
                )?;
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::MessageThrow {
                message_ref,
                target,
                correlation_expression,
                payload_expression,
                ttl_seconds,
            }
            | ProcessNodeKind::SendTask {
                message_ref,
                target,
                correlation_expression,
                payload_expression,
                ttl_seconds,
            } => {
                ensure!(
                    message_ids.contains(message_ref.as_str()),
                    "message throw {} references an unknown declaration",
                    node.id
                );
                used_messages.insert(message_ref.as_str());
                validate_message_target(target, true)?;
                validate_expression(
                    correlation_expression,
                    "message correlation expression",
                    true,
                )?;
                validate_expression(payload_expression, "message payload expression", true)?;
                ensure!(
                    (1..=604_800).contains(ttl_seconds),
                    "message TTL outside 1..=604800 seconds"
                );
            }
            ProcessNodeKind::SignalCatch {
                signal_ref,
                output_mapping,
            } => {
                ensure!(
                    signal_ids.contains(signal_ref.as_str()),
                    "signal catch {} references an unknown declaration",
                    node.id
                );
                used_signals.insert(signal_ref.as_str());
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::SignalThrow {
                signal_ref,
                payload_expression,
                ttl_seconds,
            } => {
                ensure!(
                    signal_ids.contains(signal_ref.as_str()),
                    "signal throw {} references an unknown declaration",
                    node.id
                );
                used_signals.insert(signal_ref.as_str());
                validate_expression(payload_expression, "signal payload expression", true)?;
                ensure!(
                    (1..=604_800).contains(ttl_seconds),
                    "signal TTL outside 1..=604800 seconds"
                );
            }
            ProcessNodeKind::BoundaryError {
                attached_to_id,
                error_ref,
                output_mapping,
            } => {
                if let Some(reference) = error_ref {
                    ensure!(
                        error_ids.contains(reference.as_str()),
                        "boundary error {} references an unknown declaration",
                        node.id
                    );
                    used_errors.insert(reference.as_str());
                }
                ensure!(
                    boundary_error_handlers.insert((attached_to_id.as_str(), error_ref.as_deref())),
                    "duplicate boundary error handler on {}",
                    attached_to_id
                );
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::BoundaryEscalation {
                attached_to_id,
                escalation_ref,
                output_mapping,
                ..
            } => {
                if let Some(reference) = escalation_ref {
                    ensure!(
                        escalation_ids.contains(reference.as_str()),
                        "boundary escalation {} references an unknown declaration",
                        node.id
                    );
                    used_escalations.insert(reference.as_str());
                }
                ensure!(
                    boundary_escalation_handlers
                        .insert((attached_to_id.as_str(), escalation_ref.as_deref())),
                    "duplicate boundary escalation handler on {}",
                    attached_to_id
                );
                validate_mapping(output_mapping, false)?;
            }
            ProcessNodeKind::SubProcess {
                body,
                input_mapping,
                output_mapping,
            } => {
                ensure!(depth < 3, "embedded subprocess depth exceeds three levels");
                validate_mapping(input_mapping, false)?;
                validate_mapping(output_mapping, false)?;
                validate_body(
                    &body.nodes,
                    &body.sequence_flows,
                    &body.diagram,
                    &body.variables,
                    depth + 1,
                    message_ids,
                    error_ids,
                    escalation_ids,
                    signal_ids,
                    used_messages,
                    used_errors,
                    used_escalations,
                    used_signals,
                    allow_unbound,
                )
                .with_context(|| format!("embedded subprocess {}", node.id))?;
            }
            ProcessNodeKind::CallActivity(call) => {
                let called_element = match &call.target {
                    ProcessCallTarget::PublishedBody {
                        definition_id,
                        version,
                        called_element,
                    } => {
                        uuid::Uuid::parse_str(definition_id).with_context(|| {
                            format!("call activity {} has invalid target definition", node.id)
                        })?;
                        ensure!(
                            *version > 0,
                            "call activity {} requires an exact published target version",
                            node.id
                        );
                        called_element
                    }
                    ProcessCallTarget::LocalBody { called_element } => called_element,
                };
                ensure!(
                    valid_id(&called_element.process_id)
                        && !called_element.namespace_uri.is_empty(),
                    "call activity {} requires an exact target QName",
                    node.id
                );
                validate_mapping(&call.input_mapping, false)?;
                validate_mapping(&call.output_mapping, false)?;
            }
            ProcessNodeKind::ErrorEnd { error_ref } => {
                ensure!(
                    error_ids.contains(error_ref.as_str()),
                    "error end {} references an unknown declaration",
                    node.id
                );
                used_errors.insert(error_ref.as_str());
            }
            _ => {}
        }
    }
    let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut incoming: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut flow_ids = HashSet::new();
    for flow in graph_flows {
        ensure!(valid_id(&flow.id), "invalid sequence flow ID: {}", flow.id);
        ensure!(
            flow_ids.insert(flow.id.as_str()),
            "duplicate sequence flow ID: {}",
            flow.id
        );
        ensure!(
            nodes.contains_key(flow.source_id.as_str())
                && nodes.contains_key(flow.target_id.as_str()),
            "sequence flow {} references missing node",
            flow.id
        );
        ensure!(
            flow.source_id != flow.target_id,
            "self-loop {} is unsupported in B1",
            flow.id
        );
        if let Some(condition) = &flow.condition {
            expr::validate_syntax(condition, None)
                .with_context(|| format!("sequence flow {} condition", flow.id))?;
        }
        outgoing
            .entry(&flow.source_id)
            .or_default()
            .push(&flow.target_id);
        incoming
            .entry(&flow.target_id)
            .or_default()
            .push(&flow.source_id);
    }
    let link_pairs = link_pairs(graph_nodes)?;

    let starts: Vec<_> = graph_nodes
        .iter()
        .filter(|node| {
            matches!(
                node.kind,
                ProcessNodeKind::Start
                    | ProcessNodeKind::TimerStart { .. }
                    | ProcessNodeKind::MessageStart { .. }
            )
        })
        .collect();
    if depth > 0 {
        ensure!(
            starts
                .iter()
                .all(|node| matches!(node.kind, ProcessNodeKind::Start)),
            "timer and message starts are root-only"
        );
    }
    ensure!(
        if depth == 0 {
            (1..=32).contains(&starts.len())
        } else {
            starts.len() == 1
        },
        "process requires eligible start events in its selected body"
    );
    ensure!(
        graph_nodes.iter().any(|node| matches!(
            node.kind,
            ProcessNodeKind::End | ProcessNodeKind::ErrorEnd { .. } | ProcessNodeKind::TerminateEnd
        )),
        "process requires an end event"
    );
    for node in graph_nodes {
        let in_count = incoming.get(node.id.as_str()).map_or(0, Vec::len);
        let out_count = outgoing.get(node.id.as_str()).map_or(0, Vec::len);
        match &node.kind {
            ProcessNodeKind::LinkThrow { .. } => ensure!(
                in_count >= 1 && out_count == 0 && link_pairs.contains_key(node.id.as_str()),
                "Link Throw {} requires incoming flows and one Catch in its body",
                node.id
            ),
            ProcessNodeKind::LinkCatch { .. } => ensure!(
                in_count == 0 && out_count == 1,
                "Link Catch {} requires one outgoing flow and no incoming flow",
                node.id
            ),
            ProcessNodeKind::Start
            | ProcessNodeKind::TimerStart { .. }
            | ProcessNodeKind::MessageStart { .. } => ensure!(
                in_count == 0 && out_count == 1,
                "start event must have one outgoing flow and no incoming flow"
            ),
            ProcessNodeKind::BoundaryTimer { attached_to_id, .. }
            | ProcessNodeKind::BoundaryMessage { attached_to_id, .. }
            | ProcessNodeKind::BoundaryError { attached_to_id, .. }
            | ProcessNodeKind::BoundaryEscalation { attached_to_id, .. } => {
                ensure!(
                    in_count == 0 && out_count == 1,
                    "boundary event {} needs one outgoing flow and no incoming flow",
                    node.id
                );
                ensure!(
                    matches!(
                        nodes.get(attached_to_id.as_str()).map(|node| &node.kind),
                        Some(
                            ProcessNodeKind::ServiceTask { .. }
                                | ProcessNodeKind::SubProcess { .. }
                                | ProcessNodeKind::CallActivity(..)
                        )
                    ) || (!matches!(
                        node.kind,
                        ProcessNodeKind::BoundaryError { .. }
                            | ProcessNodeKind::BoundaryEscalation { .. }
                    ) && matches!(
                        nodes.get(attached_to_id.as_str()).map(|node| &node.kind),
                        Some(ProcessNodeKind::UserTask { .. })
                    )) || (matches!(
                        node.kind,
                        ProcessNodeKind::BoundaryTimer { .. }
                            | ProcessNodeKind::BoundaryMessage { .. }
                    ) && matches!(
                        nodes.get(attached_to_id.as_str()).map(|node| &node.kind),
                        Some(
                            ProcessNodeKind::SendTask { .. }
                                | ProcessNodeKind::ManualTask { .. }
                                | ProcessNodeKind::ReceiveTask { .. }
                                | ProcessNodeKind::ScriptTask { .. }
                        )
                    )),
                    "boundary event {} has an unsupported attachment",
                    node.id
                );
                if matches!(node.kind, ProcessNodeKind::BoundaryEscalation { .. }) {
                    // Only a business (Contract) result can be escalated: it comes
                    // from a result expression, from the report of an agent or from
                    // the verdict of a test or critic.
                    ensure!(
                        matches!(nodes.get(attached_to_id.as_str()).map(|node| &node.kind),
                        Some(ProcessNodeKind::ServiceTask { result_expression: Some(expression), .. })
                            if !expression.is_empty())
                            || matches!(nodes.get(attached_to_id.as_str()).map(|node| &node.kind),
                        Some(ProcessNodeKind::ServiceTask {
                            implementation: ServiceImplementation::Agent { .. }, ..
                        }))
                            || matches!(nodes.get(attached_to_id.as_str()).map(|node| &node.kind),
                        Some(ProcessNodeKind::ServiceTask { verification, .. })
                            if verification.automatic().is_some()),
                        "boundary escalation {} requires a ServiceTask with result expression, an agent or a test or critic verification",
                        node.id
                    );
                }
            }
            ProcessNodeKind::EventBasedGateway => {
                ensure!(
                    in_count == 1 && (2..=8).contains(&out_count),
                    "event gateway {} needs one incoming and 2..=8 outgoing flows",
                    node.id
                );
                let branches: Vec<_> = graph_flows
                    .iter()
                    .filter(|flow| flow.source_id == node.id)
                    .map(|flow| nodes[flow.target_id.as_str()])
                    .collect();
                if branches
                    .iter()
                    .any(|branch| matches!(branch.kind, ProcessNodeKind::ReceiveTask { .. }))
                    && branches
                        .iter()
                        .any(|branch| matches!(branch.kind, ProcessNodeKind::MessageCatch { .. }))
                {
                    bail!(EventGatewayProfileError {
                        node_id: node.id.clone(),
                        reason: format!(
                            "event gateway {} cannot mix ReceiveTask with MessageCatch",
                            node.id
                        )
                    });
                }
                for flow in graph_flows.iter().filter(|flow| flow.source_id == node.id) {
                    ensure!(
                        flow.condition.is_none(),
                        "event gateway {} cannot have conditions",
                        node.id
                    );
                    let branch = nodes[flow.target_id.as_str()];
                    if !matches!(
                        branch.kind,
                        ProcessNodeKind::MessageCatch { .. }
                            | ProcessNodeKind::ReceiveTask { .. }
                            | ProcessNodeKind::SignalCatch { .. }
                    ) && !matches!(&branch.kind, ProcessNodeKind::TimerCatch { timer }
                            if matches!(timer, ProcessTimerSpec::Date { .. } | ProcessTimerSpec::Duration { .. }
                                | ProcessTimerSpec::WorkingDuration { .. }))
                    {
                        bail!(EventGatewayProfileError { node_id: branch.id.clone(),
                            reason: format!("event gateway {} must branch directly to one-shot catches or ReceiveTask",
                                node.id) });
                    }
                    if incoming.get(branch.id.as_str()).map_or(0, Vec::len) != 1
                        || outgoing.get(branch.id.as_str()).map_or(0, Vec::len) != 1
                    {
                        bail!(EventGatewayProfileError {
                            node_id: branch.id.clone(),
                            reason: format!(
                                "event gateway child {} must have one incoming and outgoing flow",
                                branch.id
                            )
                        });
                    }
                    if matches!(branch.kind, ProcessNodeKind::ReceiveTask { .. }) {
                        if let Some(boundary) =
                            graph_nodes.iter().find(|candidate| match &candidate.kind {
                                ProcessNodeKind::BoundaryTimer { attached_to_id, .. }
                                | ProcessNodeKind::BoundaryMessage { attached_to_id, .. }
                                | ProcessNodeKind::BoundaryError { attached_to_id, .. }
                                | ProcessNodeKind::BoundaryEscalation { attached_to_id, .. } => {
                                    attached_to_id == &branch.id
                                }
                                _ => false,
                            })
                        {
                            bail!(EventGatewayProfileError { node_id: boundary.id.clone(),
                                reason: format!("event gateway target ReceiveTask {} cannot have attached boundary {}",
                                    branch.id, boundary.id) });
                        }
                    }
                }
            }
            ProcessNodeKind::End
            | ProcessNodeKind::ErrorEnd { .. }
            | ProcessNodeKind::TerminateEnd => ensure!(
                out_count == 0 && in_count >= 1,
                "end event must have incoming flow and no outgoing flow"
            ),
            ProcessNodeKind::ParallelGateway => ensure!(
                (in_count == 1 && out_count >= 2) || (in_count >= 2 && out_count == 1),
                "parallel gateway {} must be a split or join",
                node.id
            ),
            ProcessNodeKind::InclusiveGateway { default_flow_id } => {
                let split = in_count == 1 && (2..=8).contains(&out_count);
                let join = (2..=8).contains(&in_count) && out_count == 1;
                ensure!(
                    split || join,
                    "inclusive gateway {} must be a split or join with 2..=8 branches",
                    node.id
                );
                if split {
                    if let Some(default_id) = default_flow_id {
                        ensure!(
                            graph_flows.iter().any(|flow| flow.id == *default_id
                                && flow.source_id == node.id
                                && flow.condition.is_none()),
                            "inclusive gateway {} has invalid default flow {}",
                            node.id,
                            default_id
                        );
                    }
                    for flow in graph_flows.iter().filter(|flow| flow.source_id == node.id) {
                        if default_flow_id.as_deref() == Some(flow.id.as_str()) {
                            ensure!(
                                flow.condition.is_none(),
                                "inclusive gateway {} default flow {} cannot have a condition",
                                node.id,
                                flow.id
                            );
                        } else {
                            let condition = flow
                                .condition
                                .as_deref()
                                .filter(|condition| !condition.trim().is_empty())
                                .with_context(|| {
                                    format!(
                                        "inclusive gateway {} flow {} requires a condition",
                                        node.id, flow.id
                                    )
                                })?;
                            validate_expression(
                                condition,
                                &format!(
                                    "inclusive gateway {} flow {} condition",
                                    node.id, flow.id
                                ),
                                true,
                            )?;
                        }
                    }
                } else {
                    ensure!(
                        default_flow_id.is_none(),
                        "inclusive join {} cannot have a default flow",
                        node.id
                    );
                }
            }
            ProcessNodeKind::ExclusiveGateway { default_flow_id } => {
                ensure!(
                    in_count >= 1 && out_count >= 1,
                    "exclusive gateway {} has no path",
                    node.id
                );
                if let Some(default_id) = default_flow_id {
                    ensure!(
                        graph_flows.iter().any(|flow| flow.id == *default_id
                            && flow.source_id == node.id
                            && flow.condition.is_none()),
                        "exclusive gateway {} has invalid default flow",
                        node.id
                    );
                }
            }
            _ => ensure!(
                in_count >= 1 && out_count == 1,
                "activity {} must have an incoming and one outgoing flow",
                node.id
            ),
        }
        if !matches!(
            node.kind,
            ProcessNodeKind::ExclusiveGateway { .. } | ProcessNodeKind::InclusiveGateway { .. }
        ) {
            ensure!(
                graph_flows
                    .iter()
                    .filter(|flow| flow.source_id == node.id)
                    .all(|flow| flow.condition.is_none()),
                "conditions require an exclusive or inclusive gateway"
            );
        } else if matches!(node.kind, ProcessNodeKind::InclusiveGateway { .. }) && out_count == 1 {
            ensure!(
                graph_flows
                    .iter()
                    .filter(|flow| flow.source_id == node.id)
                    .all(|flow| flow.condition.is_none()),
                "inclusive join {} cannot have an outgoing condition",
                node.id
            );
        }
    }
    let pairs = gateway_pairs(graph_nodes, graph_flows)?;
    let joins: HashMap<&str, &str> = pairs
        .iter()
        .filter_map(|(split, pair)| {
            pair.join_node_id
                .as_deref()
                .map(|join| (join, split.as_str()))
        })
        .collect();
    let mut graph_outgoing = outgoing.clone();
    for (throw_id, catch_id) in &link_pairs {
        graph_outgoing.entry(*throw_id).or_default().push(*catch_id);
    }
    for node in graph_nodes {
        if let ProcessNodeKind::BoundaryTimer { attached_to_id, .. }
        | ProcessNodeKind::BoundaryMessage { attached_to_id, .. }
        | ProcessNodeKind::BoundaryError { attached_to_id, .. }
        | ProcessNodeKind::BoundaryEscalation { attached_to_id, .. } = &node.kind
        {
            graph_outgoing
                .entry(attached_to_id.as_str())
                .or_default()
                .push(node.id.as_str());
        }
    }
    // A case may come back to a step it has left, by an arrow or by a Link. A
    // loop that never waits is stopped by the runtime
    // (`limit_immediate_lineage`), so only reachability is asked for here.
    let mut queue = VecDeque::from_iter(starts.iter().map(|start| start.id.as_str()));
    let mut order = Vec::with_capacity(nodes.len());
    let mut reached = HashSet::new();
    while let Some(node_id) = queue.pop_front() {
        if !reached.insert(node_id) {
            continue;
        }
        order.push(node_id);
        queue.extend(graph_outgoing.get(node_id).into_iter().flatten().copied());
    }
    ensure!(order.len() == graph_nodes.len(), "process contains an unreachable node");
    let mut previous = HashMap::<&str, Vec<&str>>::new();
    for (source, targets) in &graph_outgoing {
        for target in targets {
            previous.entry(*target).or_default().push(*source);
        }
    }
    let mut can_end = HashSet::new();
    let mut reverse: VecDeque<&str> = graph_nodes
        .iter()
        .filter(|node| {
            matches!(
                node.kind,
                ProcessNodeKind::End | ProcessNodeKind::ErrorEnd { .. } | ProcessNodeKind::TerminateEnd
            )
        })
        .map(|node| node.id.as_str())
        .collect();
    while let Some(node_id) = reverse.pop_front() {
        if can_end.insert(node_id) {
            reverse.extend(previous.get(node_id).into_iter().flatten().copied());
        }
    }
    ensure!(
        can_end.len() == nodes.len(),
        "process contains a dead-end path"
    );
    let mut states: HashMap<&str, (String, Vec<String>)> = HashMap::new();
    for start in &starts {
        states.insert(start.id.as_str(), (start.id.clone(), Vec::new()));
    }
    for node_id in &order {
        let (region, mut stack) = states
            .get(node_id)
            .cloned()
            .context("process node has no activation region")?;
        let node = nodes[node_id];
        if matches!(
            node.kind,
            ProcessNodeKind::ParallelGateway | ProcessNodeKind::InclusiveGateway { .. }
        ) {
            if outgoing.get(node_id).is_some_and(|flows| flows.len() >= 2) {
                stack.push((*node_id).to_string());
            } else {
                let split = joins
                    .get(node_id)
                    .context("gateway join lacks its paired split")?;
                ensure!(
                    stack.pop().as_deref() == Some(*split),
                    "gateway join {} has an invalid activation stack",
                    node_id
                );
            }
        }
        if matches!(
            node.kind,
            ProcessNodeKind::End | ProcessNodeKind::ErrorEnd { .. }
        ) {
            ensure!(stack.is_empty(), "end event has an open gateway activation");
        }
        for target in graph_outgoing.get(node_id).into_iter().flatten() {
            if matches!(
                nodes[target].kind,
                ProcessNodeKind::End
                    | ProcessNodeKind::ErrorEnd { .. }
                    | ProcessNodeKind::TerminateEnd
            ) {
                if !matches!(nodes[target].kind, ProcessNodeKind::TerminateEnd) {
                    ensure!(
                        stack.is_empty(),
                        "boundary or main path ends inside a gateway fork"
                    );
                }
                states
                    .entry(*target)
                    .or_insert_with(|| (region.clone(), stack.clone()));
            } else if let Some(existing) = states.get(target) {
                ensure!(
                    existing.0 == region && existing.1 == stack,
                    "boundary path merges with another active region at {}",
                    target
                );
            } else {
                states.insert(*target, (region.clone(), stack.clone()));
            }
        }
        for boundary in graph_nodes.iter().filter(|candidate| {
            matches!(&candidate.kind,
                ProcessNodeKind::BoundaryTimer { attached_to_id, .. }
                | ProcessNodeKind::BoundaryMessage { attached_to_id, .. }
                | ProcessNodeKind::BoundaryError { attached_to_id, .. }
                | ProcessNodeKind::BoundaryEscalation { attached_to_id, .. }
                if attached_to_id.as_str() == *node_id)
        }) {
            ensure!(
                stack.is_empty(),
                "boundary event {} attaches inside an active gateway fork",
                boundary.id
            );
            states.insert(boundary.id.as_str(), (boundary.id.clone(), Vec::new()));
        }
    }
    validate_event_gateway_regions(graph_nodes, graph_flows, &nodes, &graph_outgoing, &order)?;
    validate_escalation_prefixes(graph_nodes, graph_flows, true)?;
    validate_diagram(diagram, graph_nodes, graph_flows, &nodes, &flow_ids)?;
    Ok(())
}

#[derive(Debug)]
pub(super) struct EventGatewayProfileError {
    pub node_id: String,
    pub reason: String,
}

impl std::fmt::Display for EventGatewayProfileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for EventGatewayProfileError {}

#[derive(Debug)]
pub(super) struct EscalationPathError {
    pub boundary_id: String,
    pub flow_id: Option<String>,
    pub node_id: Option<String>,
    pub reason: ProcessEscalationPathReason,
}

impl std::fmt::Display for EscalationPathError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self.reason {
            ProcessEscalationPathReason::CrossBody => "cross_body",
            ProcessEscalationPathReason::ScopeEntry => "scope_entry",
            ProcessEscalationPathReason::CallEntry => "call_entry",
            ProcessEscalationPathReason::TerminalBeforeWait => "terminal_before_wait",
            ProcessEscalationPathReason::VariableWrite => "variable_write",
            ProcessEscalationPathReason::InvalidGateway => "invalid_gateway",
            ProcessEscalationPathReason::NoDurableWait => "no_durable_wait",
        };
        write!(
            formatter,
            "escalation boundary {} has unsupported immediate path {reason} at {}",
            self.boundary_id,
            self.flow_id
                .as_deref()
                .or(self.node_id.as_deref())
                .unwrap_or(&self.boundary_id)
        )
    }
}

impl std::error::Error for EscalationPathError {}

struct EscalationPrefixProof<'a> {
    boundary_id: &'a str,
    nodes: HashMap<&'a str, &'a ProcessNode>,
    outgoing: HashMap<&'a str, Vec<&'a ProcessSequenceFlow>>,
    pairs: HashMap<String, GatewayPair>,
    memo: HashMap<(String, Option<String>), bool>,
    active: HashSet<(String, Option<String>)>,
    complete: bool,
    inspections: usize,
}

impl EscalationPrefixProof<'_> {
    fn failure(
        &self,
        flow_id: Option<&str>,
        node_id: Option<&str>,
        reason: ProcessEscalationPathReason,
    ) -> anyhow::Error {
        EscalationPathError {
            boundary_id: self.boundary_id.to_string(),
            flow_id: flow_id.map(str::to_string),
            node_id: node_id.map(str::to_string),
            reason,
        }
        .into()
    }

    fn follow_one(&mut self, node_id: &str, stop_join: Option<&str>) -> Result<bool> {
        let outgoing = self.outgoing.get(node_id).cloned().unwrap_or_default();
        if outgoing.len() != 1 {
            if !self.complete {
                return Ok(false);
            }
            return Err(self.failure(
                None,
                Some(node_id),
                ProcessEscalationPathReason::NoDurableWait,
            ));
        }
        self.visit(&outgoing[0].target_id, stop_join, Some(&outgoing[0].id))
    }

    fn visit(
        &mut self,
        node_id: &str,
        stop_join: Option<&str>,
        incoming_flow: Option<&str>,
    ) -> Result<bool> {
        self.inspections += 1;
        if self.inspections > 2_129_920 {
            return Err(self.failure(
                incoming_flow,
                Some(node_id),
                ProcessEscalationPathReason::InvalidGateway,
            ));
        }
        if stop_join == Some(node_id) {
            return Ok(true);
        }
        let key = (node_id.to_string(), stop_join.map(str::to_string));
        if let Some(value) = self.memo.get(&key) {
            return Ok(*value);
        }
        let limit = self.nodes.len() * (self.pairs.len() + 1);
        if self.memo.len() + self.active.len() > limit || !self.active.insert(key.clone()) {
            return Err(self.failure(
                incoming_flow,
                Some(node_id),
                ProcessEscalationPathReason::InvalidGateway,
            ));
        }
        let result = (|| {
            let node = match self.nodes.get(node_id).copied() {
                Some(node) => node,
                None => {
                    return Err(self.failure(
                        incoming_flow,
                        Some(node_id),
                        ProcessEscalationPathReason::CrossBody,
                    ))
                }
            };
            match &node.kind {
                ProcessNodeKind::UserTask { .. }
                | ProcessNodeKind::ManualTask { .. }
                | ProcessNodeKind::ServiceTask { .. }
                | ProcessNodeKind::TimerCatch { .. }
                | ProcessNodeKind::MessageCatch { .. }
                | ProcessNodeKind::ReceiveTask { .. }
                | ProcessNodeKind::SignalCatch { .. }
                | ProcessNodeKind::EventBasedGateway => Ok(false),
                ProcessNodeKind::MessageThrow { .. }
                | ProcessNodeKind::SendTask { .. }
                | ProcessNodeKind::SignalThrow { .. }
                | ProcessNodeKind::ScriptTask { .. } => self.follow_one(node_id, stop_join),
                ProcessNodeKind::ExclusiveGateway { .. } => {
                    let outgoing = self.outgoing.get(node_id).cloned().unwrap_or_default();
                    if outgoing.is_empty() && !self.complete {
                        return Ok(false);
                    }
                    if outgoing.is_empty() {
                        return Err(self.failure(
                            incoming_flow,
                            Some(node_id),
                            ProcessEscalationPathReason::NoDurableWait,
                        ));
                    }
                    let mut may_sync = false;
                    for edge in outgoing {
                        may_sync |= self.visit(&edge.target_id, stop_join, Some(&edge.id))?;
                    }
                    Ok(may_sync)
                }
                ProcessNodeKind::ParallelGateway | ProcessNodeKind::InclusiveGateway { .. } => {
                    if let Some(pair) = self.pairs.get(node_id).cloned() {
                        let branches = self.outgoing.get(node_id).cloned().unwrap_or_default();
                        let mut arrivals = Vec::with_capacity(branches.len());
                        for edge in branches {
                            arrivals.push(self.visit(
                                &edge.target_id,
                                pair.join_node_id.as_deref(),
                                Some(&edge.id),
                            )?);
                        }
                        let may_join = match pair.kind {
                            GatewayKind::Parallel => arrivals.iter().all(|arrival| *arrival),
                            GatewayKind::Inclusive => arrivals.iter().any(|arrival| *arrival),
                        };
                        if may_join {
                            if let Some(join_id) = pair.join_node_id.as_deref() {
                                self.follow_one(join_id, stop_join)
                            } else {
                                Ok(false)
                            }
                        } else {
                            Ok(false)
                        }
                    } else if !self.complete {
                        Ok(false)
                    } else {
                        Err(self.failure(
                            incoming_flow,
                            Some(node_id),
                            ProcessEscalationPathReason::InvalidGateway,
                        ))
                    }
                }
                ProcessNodeKind::End
                | ProcessNodeKind::ErrorEnd { .. }
                | ProcessNodeKind::TerminateEnd => Err(self.failure(
                    incoming_flow,
                    Some(node_id),
                    ProcessEscalationPathReason::TerminalBeforeWait,
                )),
                ProcessNodeKind::SubProcess { .. } => Err(self.failure(
                    incoming_flow,
                    Some(node_id),
                    ProcessEscalationPathReason::ScopeEntry,
                )),
                ProcessNodeKind::CallActivity(..) => Err(self.failure(
                    incoming_flow,
                    Some(node_id),
                    ProcessEscalationPathReason::CallEntry,
                )),
                _ => Err(self.failure(
                    incoming_flow,
                    Some(node_id),
                    ProcessEscalationPathReason::NoDurableWait,
                )),
            }
        })();
        self.active.remove(&key);
        if let Ok(value) = &result {
            self.memo.insert(key, *value);
        }
        result
    }
}

fn validate_escalation_prefixes(
    nodes: &[ProcessNode],
    flows: &[ProcessSequenceFlow],
    complete: bool,
) -> Result<()> {
    if !nodes
        .iter()
        .any(|node| matches!(node.kind, ProcessNodeKind::BoundaryEscalation { .. }))
    {
        for node in nodes {
            if let ProcessNodeKind::SubProcess { body, .. } = &node.kind {
                validate_escalation_prefixes(&body.nodes, &body.sequence_flows, complete)?;
            }
        }
        return Ok(());
    }
    let pairs = match gateway_pairs(nodes, flows) {
        Ok(pairs) => pairs,
        Err(error) if !complete => {
            let _ = error;
            HashMap::new()
        }
        Err(error) => return Err(error),
    };
    for boundary in nodes
        .iter()
        .filter(|node| matches!(node.kind, ProcessNodeKind::BoundaryEscalation { .. }))
    {
        let starts: Vec<_> = flows
            .iter()
            .filter(|flow| flow.source_id == boundary.id)
            .collect();
        if starts.len() != 1 && !complete {
            continue;
        }
        ensure!(
            starts.len() == 1,
            "escalation boundary {} needs one outgoing flow",
            boundary.id
        );
        let mut proof = EscalationPrefixProof {
            boundary_id: &boundary.id,
            nodes: nodes.iter().map(|node| (node.id.as_str(), node)).collect(),
            outgoing: {
                let mut outgoing: HashMap<&str, Vec<&ProcessSequenceFlow>> = HashMap::new();
                for flow in flows {
                    outgoing.entry(&flow.source_id).or_default().push(flow);
                }
                outgoing
            },
            pairs: pairs.clone(),
            memo: HashMap::new(),
            active: HashSet::new(),
            complete,
            inspections: 0,
        };
        proof.visit(&starts[0].target_id, None, Some(&starts[0].id))?;
    }
    for node in nodes {
        if let ProcessNodeKind::SubProcess { body, .. } = &node.kind {
            validate_escalation_prefixes(&body.nodes, &body.sequence_flows, complete)?;
        }
    }
    Ok(())
}

fn validate_event_gateway_regions<'a>(
    graph_nodes: &'a [ProcessNode],
    graph_flows: &[ProcessSequenceFlow],
    nodes: &HashMap<&'a str, &'a tentaflow_protocol::processes::ProcessNode>,
    outgoing: &HashMap<&'a str, Vec<&'a str>>,
    order: &[&'a str],
) -> Result<()> {
    for gateway in graph_nodes
        .iter()
        .filter(|node| matches!(node.kind, ProcessNodeKind::EventBasedGateway))
    {
        let branches = outgoing
            .get(gateway.id.as_str())
            .context("event gateway lacks branches")?;
        let mut branch_reach = Vec::with_capacity(branches.len());
        for branch in branches {
            let mut reached = HashSet::new();
            let mut queue = VecDeque::from([*branch]);
            while let Some(current) = queue.pop_front() {
                if reached.insert(current) {
                    queue.extend(outgoing.get(current).into_iter().flatten().copied());
                }
            }
            branch_reach.push(reached);
        }
        let common = order
            .iter()
            .copied()
            .find(|node_id| branch_reach.iter().all(|reach| reach.contains(node_id)));
        if let Some(common) = common {
            ensure!(
                matches!(
                    nodes[common].kind,
                    ProcessNodeKind::End
                        | ProcessNodeKind::ErrorEnd { .. }
                        | ProcessNodeKind::TerminateEnd
                ) || matches!(&nodes[common].kind, ProcessNodeKind::ExclusiveGateway { default_flow_id: None }
                        if outgoing.get(common).map_or(0, Vec::len) == 1
                            && graph_flows.iter().filter(|flow| flow.source_id == common).all(|flow| flow.condition.is_none())),
                "event gateway {} branches merge at unsupported node {}",
                gateway.id,
                common
            );
        } else {
            ensure!(
                branch_reach.iter().any(|reach| reach
                    .iter()
                    .any(|id| matches!(nodes[*id].kind, ProcessNodeKind::TerminateEnd))),
                "event gateway {} has no common exclusive merge or terminal escape",
                gateway.id
            );
        }
        let mut visited_regions = HashSet::new();
        for branch in branches {
            let mut reached = HashSet::new();
            let mut queue = VecDeque::from([*branch]);
            while let Some(current) = queue.pop_front() {
                if common == Some(current) || !reached.insert(current) {
                    continue;
                }
                if matches!(nodes[current].kind, ProcessNodeKind::TerminateEnd) {
                    continue;
                }
                if matches!(
                    nodes[current].kind,
                    ProcessNodeKind::End | ProcessNodeKind::ErrorEnd { .. }
                ) {
                    ensure!(
                        common.is_none(),
                        "event gateway {} branch ends before common merge {}",
                        gateway.id,
                        common.unwrap_or_default()
                    );
                    continue;
                }
                ensure!(
                    !matches!(nodes[current].kind, ProcessNodeKind::EventBasedGateway),
                    "event gateway {} has a nested event race",
                    gateway.id
                );
                ensure!(
                    visited_regions.insert(current),
                    "event gateway {} branches share node {} before merge",
                    gateway.id,
                    current
                );
                queue.extend(outgoing.get(current).into_iter().flatten().copied());
            }
        }
    }
    Ok(())
}

/// Addon and tool identifiers end up inside the `tool:<addon>/<tool>` source
/// reference, so they must not contain its separators.
/// An agent step may think for an hour; every other implementation answers in
/// ten minutes at most.
fn service_timeout_ceiling(implementation: &ServiceImplementation) -> u32 {
    match implementation {
        ServiceImplementation::Agent { .. } => 3600,
        _ => 600,
    }
}

pub const MAX_RETRY_ATTEMPTS: u8 = 10;
pub const MIN_RETRY_DELAY_SECONDS: u32 = 1;
pub const MAX_RETRY_DELAY_SECONDS: u32 = 24 * 60 * 60;
pub const MIN_RETRY_FACTOR_PERCENT: u32 = 101;
pub const MAX_RETRY_FACTOR_PERCENT: u32 = 1000;

/// A retry policy stays inside the limits the UI offers, so a delay can neither
/// busy-loop a failing task nor park an instance for longer than a day.
fn validate_retry_policy(node_id: &str, retry: Option<&ProcessRetryPolicy>) -> Result<()> {
    let Some(policy) = retry else { return Ok(()) };
    ensure!(
        (1..=MAX_RETRY_ATTEMPTS).contains(&policy.max_attempts),
        "service task {node_id} retry attempts are outside 1..={MAX_RETRY_ATTEMPTS}"
    );
    ensure!(
        (MIN_RETRY_DELAY_SECONDS..=MAX_RETRY_DELAY_SECONDS).contains(&policy.delay_seconds),
        "service task {node_id} retry delay is outside {MIN_RETRY_DELAY_SECONDS}..={MAX_RETRY_DELAY_SECONDS} seconds"
    );
    if let ProcessRetryBackoff::Exponential { factor_percent, max_delay_seconds } = &policy.backoff {
        ensure!(
            (MIN_RETRY_FACTOR_PERCENT..=MAX_RETRY_FACTOR_PERCENT).contains(factor_percent),
            "service task {node_id} retry factor is outside {MIN_RETRY_FACTOR_PERCENT}..={MAX_RETRY_FACTOR_PERCENT} percent"
        );
        ensure!(
            (policy.delay_seconds..=MAX_RETRY_DELAY_SECONDS).contains(max_delay_seconds),
            "service task {node_id} retry delay cap is outside {}..={MAX_RETRY_DELAY_SECONDS} seconds",
            policy.delay_seconds
        );
    }
    Ok(())
}

/// Seconds to wait before automatic retry number `retry_number` (1 is the
/// first repeat) of a failure. Integer arithmetic that saturates at the cap, so
/// a large factor cannot overflow. Each step rounds up to a whole second.
pub(super) fn retry_delay_seconds(policy: &ProcessRetryPolicy, retry_number: u32) -> u32 {
    match &policy.backoff {
        ProcessRetryBackoff::Fixed => policy.delay_seconds,
        ProcessRetryBackoff::Exponential { factor_percent, max_delay_seconds } => {
            let cap = u64::from(*max_delay_seconds);
            let mut delay = u64::from(policy.delay_seconds).min(cap);
            for _ in 1..retry_number {
                // Rounded up, so a factor above 100 percent always grows the
                // wait: truncation would keep a 1 s delay at 1 s forever.
                delay = (delay * u64::from(*factor_percent)).div_ceil(100).min(cap);
            }
            delay as u32
        }
    }
}

/// Longest criteria text a critic is given; it travels in every verification run.
pub const MAX_CRITIC_CRITERIA_BYTES: usize = 8 * 1024;

/// The shape of a `Test` or `Critic` verification. A draft may still be missing
/// its flow, agent or criteria (`complete == false`); a publishable step may not.
/// A critic that is the agent of the step would grade its own work, which is
/// the one thing the mode exists to prevent, so that is refused in drafts too.
/// A test flow that is the flow of the step grades itself the same way.
fn validate_verification(
    node_id: &str,
    verification: &tentaflow_protocol::processes::ActivityVerification,
    implementation: &ServiceImplementation,
    work_source: &str,
    complete: bool,
) -> Result<()> {
    use tentaflow_protocol::processes::ActivityVerification as V;
    match verification {
        V::Human => {}
        V::Condition { .. } => {}
        V::Test { flow_id, .. } => {
            ensure!(
                !complete || !flow_id.is_empty(),
                "service task {node_id} verifies with a test but names no flow"
            );
            ensure!(
                flow_id.len() <= 256
                    && !["tool:", "block:", "agent:"].iter().any(|prefix| flow_id.starts_with(prefix)),
                "service task {node_id} names a test flow that is not a flow"
            );
            ensure!(
                flow_id.is_empty() || flow_id != work_source,
                "service task {node_id} is verified by the flow that does its work"
            );
        }
        V::Critic { agent_id, criteria, .. } => {
            ensure!(
                !complete || !agent_id.is_empty(),
                "service task {node_id} verifies with a critic but names no agent"
            );
            if !agent_id.is_empty() {
                validate_tool_identifier(agent_id, "critic agent id", node_id)?;
            }
            ensure!(
                !complete || !criteria.trim().is_empty(),
                "service task {node_id} verifies with a critic but gives it no criteria"
            );
            ensure!(
                criteria.len() <= MAX_CRITIC_CRITERIA_BYTES,
                "service task {node_id} critic criteria exceed {MAX_CRITIC_CRITERIA_BYTES} bytes"
            );
            if let ServiceImplementation::Agent { agent_id: worker, .. } = implementation {
                ensure!(
                    worker != agent_id,
                    "service task {node_id} is verified by the agent that does its work"
                );
            }
        }
    }
    Ok(())
}

/// The agent-specific rules of a Service task. Whether the agent exists, is
/// enabled and runs on a model is a fact of the live registry and is decided at
/// pinning; this checks only what the model itself can state.
fn validate_agent_implementation(
    implementation: &ServiceImplementation,
    node_id: &str,
) -> Result<()> {
    let ServiceImplementation::Agent {
        agent_id,
        goal_expression,
        allowed_tools,
        max_iterations,
        output_schema,
    } = implementation
    else {
        return Ok(());
    };
    validate_tool_identifier(agent_id, "agent id", node_id)?;
    validate_expression(goal_expression, "agent goal expression", true)
        .with_context(|| format!("service task {node_id}"))?;
    ensure!(
        (1..=crate::db::repository::AGENT_MAX_ITERATIONS_CAP).contains(&i64::from(*max_iterations)),
        "service task {node_id} agent iterations are outside 1..={}",
        crate::db::repository::AGENT_MAX_ITERATIONS_CAP
    );
    ensure!(
        allowed_tools.len() <= MAX_AGENT_TOOLS,
        "service task {node_id} allows more than {MAX_AGENT_TOOLS} tools"
    );
    let mut seen = std::collections::HashSet::new();
    for tool in allowed_tools {
        ensure!(
            crate::agents::AllowlistEntry::parse(tool).is_some(),
            "service task {node_id} allows an unknown or malformed tool name"
        );
        ensure!(
            tool != crate::agents::CoreToolName::TaskComplete.public_name(),
            "service task {node_id} lists the completion tool, which an agent step always has"
        );
        ensure!(
            seen.insert(tool.as_str()),
            "service task {node_id} lists a tool twice"
        );
    }
    if let Some(schema) = output_schema {
        super::agent_sink::validate_output_schema(schema)
            .with_context(|| format!("service task {node_id}"))?;
    }
    Ok(())
}

const MAX_AGENT_TOOLS: usize = 64;

pub(crate) fn validate_tool_identifier(value: &str, what: &str, node_id: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
        "service task {node_id} has an invalid {what}"
    );
    Ok(())
}

fn validate_mapping(
    mapping: &std::collections::BTreeMap<String, String>,
    script_profile: bool,
) -> Result<()> {
    ensure!(
        mapping.len() <= MAX_VARIABLE_KEYS,
        "mapping exceeds 128 keys"
    );
    for (key, expression) in mapping {
        ensure!(valid_id(key), "invalid mapping key: {key}");
        if script_profile {
            expr::validate_script_profile(expression).with_context(|| format!("mapping {key}"))?;
        } else {
            expr::validate_syntax(expression, None).with_context(|| format!("mapping {key}"))?;
        }
    }
    Ok(())
}

fn validate_diagram(
    diagram: &ProcessDiagram,
    graph_nodes: &[ProcessNode],
    graph_flows: &[ProcessSequenceFlow],
    nodes: &HashMap<&str, &ProcessNode>,
    flow_ids: &HashSet<&str>,
) -> Result<()> {
    ensure!(
        diagram.shapes.len() <= graph_nodes.len() && diagram.edges.len() <= graph_flows.len(),
        "process diagram exceeds graph element count"
    );
    let mut shape_ids = HashSet::new();
    for shape in &diagram.shapes {
        ensure!(
            nodes.contains_key(shape.element_id.as_str())
                && shape_ids.insert(shape.element_id.as_str()),
            "diagram shape has missing or duplicate element"
        );
        ensure!(
            [shape.x, shape.y, shape.width, shape.height]
                .iter()
                .all(|value| value.is_finite() && value.abs() <= MAX_DI_COORDINATE)
                && shape.width > 0.0
                && shape.height > 0.0,
            "invalid process shape bounds"
        );
    }
    let mut edge_ids = HashSet::new();
    for edge in &diagram.edges {
        ensure!(
            flow_ids.contains(edge.sequence_flow_id.as_str())
                && edge_ids.insert(edge.sequence_flow_id.as_str()),
            "diagram edge has missing or duplicate sequence flow"
        );
        ensure!(
            edge.waypoints.len() >= 2
                && edge.waypoints.len() <= 64
                && edge.waypoints.iter().all(|point| {
                    point.x.is_finite()
                        && point.y.is_finite()
                        && point.x.abs() <= MAX_DI_COORDINATE
                        && point.y.abs() <= MAX_DI_COORDINATE
                }),
            "invalid process edge waypoints"
        );
    }
    Ok(())
}

fn validate_activity_io<'a>(
    node: &'a ProcessNode,
    modeling: Option<&ProcessBodyModeling>,
    variables: &BTreeMap<String, serde_json::Value>,
    all_ids: &mut HashSet<&'a str>,
    complete: bool,
) -> Result<()> {
    let Some(io) = &node.activity_io else {
        return Ok(());
    };
    ensure!(
        node.repeat.is_some() || io.coordinator_output.is_none(),
        "coordinator output requires a repeated activity",
    );
    ensure!(
        io.data_inputs.len() <= 16 && io.data_outputs.len() <= 16,
        "activity {} IO exceeds sixteen inputs or outputs",
        node.id
    );
    ensure!(
        matches!(
            node.kind,
            ProcessNodeKind::UserTask { .. }
                | ProcessNodeKind::ScriptTask { .. }
                | ProcessNodeKind::ServiceTask { .. }
                | ProcessNodeKind::ManualTask { .. }
                | ProcessNodeKind::SendTask { .. }
                | ProcessNodeKind::ReceiveTask { .. }
                | ProcessNodeKind::SubProcess { .. }
                | ProcessNodeKind::CallActivity(..)
        ),
        "activity IO on {} requires an activity",
        node.id
    );
    let mut inputs = HashSet::new();
    for input in &io.data_inputs {
        ensure!(
            valid_id(&input.id) && all_ids.insert(input.id.as_str()),
            "invalid or duplicate activity input ID: {}",
            input.id
        );
        ensure!(
            input
                .name
                .as_deref()
                .is_none_or(|name| name.len() <= 256 && !name.chars().any(char::is_control)),
            "invalid activity input name"
        );
        inputs.insert(input.id.as_str());
    }
    let mut outputs = HashSet::new();
    for output in &io.data_outputs {
        ensure!(
            valid_id(&output.id) && all_ids.insert(output.id.as_str()),
            "invalid or duplicate activity output ID: {}",
            output.id
        );
        ensure!(
            output
                .name
                .as_deref()
                .is_none_or(|name| name.len() <= 256 && !name.chars().any(char::is_control)),
            "invalid activity output name"
        );
        validate_expression(
            &output.value_expression,
            "activity output value expression",
            complete,
        )?;
        outputs.insert(output.id.as_str());
    }
    ensure!(
        valid_id(&io.input_set_id)
            && all_ids.insert(io.input_set_id.as_str())
            && valid_id(&io.output_set_id)
            && all_ids.insert(io.output_set_id.as_str()),
        "invalid or duplicate activity IO set ID"
    );
    if complete {
        ensure!(
            io.input_set.len() == inputs.len()
                && io.input_set.iter().all(|id| inputs.contains(id.as_str()))
                && io.input_set.iter().collect::<HashSet<_>>().len() == io.input_set.len()
                && io.output_set.len() == outputs.len()
                && io.output_set.iter().all(|id| outputs.contains(id.as_str()))
                && io.output_set.iter().collect::<HashSet<_>>().len() == io.output_set.len(),
            "activity {} IO sets must contain each data item exactly once",
            node.id
        );
    }
    let references = modeling.map(|modeling| &modeling.data_object_references);
    let mut input_targets = HashSet::new();
    for association in &io.input_associations {
        match association {
            tentaflow_protocol::processes::ProcessInputAssociation::DirectRef {
                id,
                source_object_ref_id,
                target_input_id,
            } => {
                ensure!(
                    valid_id(id) && all_ids.insert(id.as_str()),
                    "invalid or duplicate activity input association ID: {id}"
                );
                if complete {
                    ensure!(
                        references.is_some_and(|references| references.iter().any(|reference| {
                            reference.id == *source_object_ref_id
                                && reference
                                    .variable_binding_key
                                    .as_ref()
                                    .is_some_and(|key| variables.contains_key(key))
                        })),
                        "activity {} input association requires a bound same-body object",
                        node.id
                    );
                    ensure!(
                        inputs.contains(target_input_id.as_str())
                            && input_targets.insert(target_input_id.as_str()),
                        "activity {} input association has a missing or duplicate target",
                        node.id
                    );
                }
            }
            tentaflow_protocol::processes::ProcessInputAssociation::CelAssignment {
                id,
                from_expression,
                target_input_id,
            } => {
                ensure!(
                    valid_id(id) && all_ids.insert(id.as_str()),
                    "invalid or duplicate activity input association ID: {id}"
                );
                validate_expression(from_expression, "activity input assignment", complete)?;
                if complete {
                    ensure!(
                        inputs.contains(target_input_id.as_str())
                            && input_targets.insert(target_input_id.as_str()),
                        "activity {} input association has a missing or duplicate target",
                        node.id
                    );
                }
            }
        }
    }
    let mut output_sources = HashSet::new();
    let mut output_targets = HashSet::new();
    let mut output_aliases = HashSet::new();
    let legacy_output_mapping = match &node.kind {
        ProcessNodeKind::UserTask { output_mapping, .. }
        | ProcessNodeKind::ScriptTask { output_mapping, .. }
        | ProcessNodeKind::ServiceTask { output_mapping, .. }
        | ProcessNodeKind::ReceiveTask { output_mapping, .. }
        | ProcessNodeKind::SubProcess { output_mapping, .. } => Some(output_mapping),
        ProcessNodeKind::CallActivity(call) => Some(&call.output_mapping),
        _ => None,
    };
    let repeat_output_alias = node.repeat.as_ref().map(|repeat| match repeat {
        ProcessRepeatSpec::MultiInstance { output_collection_variable, .. }
        | ProcessRepeatSpec::StructuredLoop { output_collection_variable, .. } =>
            output_collection_variable.as_str(),
    });
    for association in &io.output_associations {
        ensure!(
            valid_id(&association.id) && all_ids.insert(association.id.as_str()),
            "invalid or duplicate activity output association ID: {}",
            association.id
        );
        if complete {
            ensure!(
                outputs.contains(association.source_output_id.as_str())
                    && output_sources.insert(association.source_output_id.as_str()),
                "activity {} output association has a missing or duplicate source",
                node.id
            );
            ensure!(
                references.is_some_and(|references| references.iter().any(|reference| reference
                    .id
                    == association.target_object_ref_id
                    && reference
                        .variable_binding_key
                        .as_ref()
                        .is_some_and(|key| variables.contains_key(key)))),
                "activity {} output association requires a bound same-body object",
                node.id
            );
            ensure!(
                output_targets.insert(association.target_object_ref_id.as_str()),
                "activity {} writes one data object more than once",
                node.id
            );
            let binding_key = references
                .and_then(|references| references.iter().find(|reference|
                    reference.id == association.target_object_ref_id))
                .and_then(|reference| reference.variable_binding_key.as_deref())
                .context("activity output association lacks its same-body binding")?;
            ensure!(output_aliases.insert(binding_key)
                && legacy_output_mapping.is_none_or(|mapping| !mapping.contains_key(binding_key))
                && repeat_output_alias != Some(binding_key),
                "activity {} writes one variable through conflicting output owners",
                node.id);
        }
    }
    if complete {
        ensure!(
            input_targets.len() == inputs.len() && output_sources.len() == outputs.len(),
            "activity {} requires one association per IO item",
            node.id
        );
        if !io.input_set.is_empty() {
            if let ProcessNodeKind::ServiceTask { input_mapping, .. } = &node.kind {
                let payload = input_mapping.get("payload").with_context(|| format!(
                    "service activity {} with authored inputs requires an explicit payload mapping",
                    node.id
                ))?;
                ensure!(
                    expr::references_variable(payload, "inputs")?,
                    "service activity {} payload mapping must reference the inputs namespace",
                    node.id
                );
            }
        }
    }
    if let Some(coordinator) = &io.coordinator_output {
        ensure!(coordinator.data_outputs.len() <= 16,
            "activity {} coordinator IO exceeds sixteen outputs", node.id);
        let mut declared = HashSet::new();
        for output in &coordinator.data_outputs {
            ensure!(valid_id(&output.id) && all_ids.insert(output.id.as_str()),
                "invalid or duplicate coordinator output ID: {}", output.id);
            ensure!(output.name.as_deref().is_none_or(|name|
                name.len() <= 256 && !name.chars().any(char::is_control)),
                "invalid coordinator output name");
            validate_expression(&output.value_expression,
                "coordinator output value expression", complete)?;
            declared.insert(output.id.as_str());
        }
        ensure!(valid_id(&coordinator.output_set_id)
            && all_ids.insert(coordinator.output_set_id.as_str()),
            "invalid or duplicate coordinator output set ID");
        if complete {
            ensure!(coordinator.output_set.len() == declared.len()
                && coordinator.output_set.iter().all(|id| declared.contains(id.as_str()))
                && coordinator.output_set.iter().collect::<HashSet<_>>().len()
                    == coordinator.output_set.len(),
                "coordinator output set must contain every output once");
        }
        let mut sources = HashSet::new();
        let mut targets = HashSet::new();
        let mut aliases = HashSet::new();
        for association in &coordinator.output_associations {
            ensure!(valid_id(&association.id) && all_ids.insert(association.id.as_str()),
                "invalid or duplicate coordinator output association ID: {}", association.id);
            if complete {
                ensure!(declared.contains(association.source_output_id.as_str())
                    && sources.insert(association.source_output_id.as_str()),
                    "coordinator output association has a missing or duplicate source");
                ensure!(targets.insert(association.target_object_ref_id.as_str()),
                    "coordinator output writes one data object more than once");
                let binding_key = references
                    .and_then(|references| references.iter().find(|reference|
                        reference.id == association.target_object_ref_id))
                    .and_then(|reference| reference.variable_binding_key.as_deref())
                    .filter(|key| variables.contains_key(*key))
                    .context("coordinator output requires a bound same-body object")?;
                ensure!(aliases.insert(binding_key)
                    && !output_aliases.contains(binding_key)
                    && legacy_output_mapping.is_none_or(|mapping| !mapping.contains_key(binding_key))
                    && repeat_output_alias != Some(binding_key),
                    "coordinator output conflicts with another parent output owner");
            }
        }
        if complete {
            ensure!(sources.len() == declared.len(),
                "coordinator output requires one association per output");
        }
    }
    Ok(())
}

fn validate_modeling<'a>(
    modeling: Option<&'a ProcessBodyModeling>,
    diagram: &'a ProcessDiagram,
    graph_nodes: &[ProcessNode],
    variables: &BTreeMap<String, serde_json::Value>,
    data_stores: &HashSet<&str>,
    all_ids: &mut HashSet<&'a str>,
) -> Result<()> {
    let Some(modeling) = modeling else {
        ensure!(
            diagram.modeling_shapes.is_empty() && diagram.modeling_edges.is_empty(),
            "modeling DI requires typed body modeling"
        );
        return Ok(());
    };
    let node_ids: HashSet<_> = graph_nodes.iter().map(|node| node.id.as_str()).collect();
    let mut shape_elements = HashSet::new();
    fn lanes<'a>(
        sets: &'a [tentaflow_protocol::processes::ProcessLaneSet],
        node_ids: &HashSet<&str>,
        shape_elements: &mut HashSet<&'a str>,
        all_ids: &mut HashSet<&'a str>,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth <= 3, "lane nesting exceeds three levels");
        for set in sets {
            ensure!(
                valid_id(&set.id) && all_ids.insert(&set.id),
                "invalid or duplicate lane set ID: {}",
                set.id
            );
            for lane in &set.lanes {
                ensure!(
                    valid_id(&lane.id) && all_ids.insert(&lane.id),
                    "invalid or duplicate lane ID: {}",
                    lane.id
                );
                ensure!(lane.name.as_deref().is_none_or(|name| name.len() <= 256
                    && !name.chars().any(char::is_control)), "invalid lane name");
                ensure!(
                    shape_elements.insert(lane.id.as_str()),
                    "duplicate lane element"
                );
                let mut refs = HashSet::new();
                for reference in &lane.flow_node_refs {
                    ensure!(
                        node_ids.contains(reference.as_str()) && refs.insert(reference.as_str()),
                        "lane {} has a missing or duplicate flow node reference",
                        lane.id
                    );
                }
                lanes(
                    &lane.child_lane_sets,
                    node_ids,
                    shape_elements,
                    all_ids,
                    depth + 1,
                )?;
            }
        }
        Ok(())
    }
    lanes(
        &modeling.lane_sets,
        &node_ids,
        &mut shape_elements,
        all_ids,
        0,
    )?;
    let mut objects = HashSet::new();
    for object in &modeling.data_objects {
        ensure!(
            valid_id(&object.id) && all_ids.insert(&object.id),
            "invalid or duplicate data object ID: {}",
            object.id
        );
        ensure!(
            object
                .name
                .as_deref()
                .is_none_or(|name| name.len() <= 256 && !name.chars().any(char::is_control)),
            "invalid data object name"
        );
        objects.insert(object.id.as_str());
    }
    let mut references = HashSet::new();
    for reference in &modeling.data_object_references {
        ensure!(
            valid_id(&reference.id) && all_ids.insert(&reference.id),
            "invalid or duplicate data object reference ID: {}",
            reference.id
        );
        ensure!(
            objects.contains(reference.data_object_ref.as_str()),
            "data object reference {} points outside its body",
            reference.id
        );
        ensure!(
            reference
                .name
                .as_deref()
                .is_none_or(|name| name.len() <= 256 && !name.chars().any(char::is_control)),
            "invalid data object reference name"
        );
        if let Some(key) = &reference.variable_binding_key {
            ensure!(
                variables.contains_key(key),
                "data object reference {} has no same-body variable binding",
                reference.id
            );
        }
        references.insert(reference.id.as_str());
        shape_elements.insert(reference.id.as_str());
    }
    for reference in &modeling.data_store_references {
        ensure!(
            valid_id(&reference.id) && all_ids.insert(&reference.id),
            "invalid or duplicate data store reference ID: {}",
            reference.id
        );
        ensure!(
            data_stores.contains(reference.data_store_ref.as_str()),
            "data store reference {} points outside this document",
            reference.id
        );
        ensure!(
            reference.name.as_deref().is_none_or(|name| name.len() <= 256
                && !name.chars().any(char::is_control)),
            "invalid data store reference name"
        );
        shape_elements.insert(reference.id.as_str());
    }
    for annotation in &modeling.text_annotations {
        ensure!(
            valid_id(&annotation.id) && all_ids.insert(&annotation.id),
            "invalid or duplicate annotation ID: {}",
            annotation.id
        );
        ensure!(
            annotation.text.len() <= 4096
                && !annotation
                    .text
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r')),
            "invalid annotation text"
        );
        shape_elements.insert(annotation.id.as_str());
    }
    let mut association_ids = HashSet::new();
    for association in &modeling.associations {
        ensure!(
            valid_id(&association.id) && all_ids.insert(&association.id),
            "invalid or duplicate association ID: {}",
            association.id
        );
        ensure!(
            (node_ids.contains(association.source_ref.as_str())
                || shape_elements.contains(association.source_ref.as_str()))
                && (node_ids.contains(association.target_ref.as_str())
                    || shape_elements.contains(association.target_ref.as_str())),
            "association {} references an element outside its body",
            association.id
        );
        association_ids.insert(association.id.as_str());
    }
    let mut diagram_elements = HashSet::new();
    for shape in &diagram.modeling_shapes {
        ensure!(
            valid_id(&shape.di_id)
                && all_ids.insert(&shape.di_id)
                && shape_elements.contains(shape.element_id.as_str())
                && diagram_elements.insert(shape.element_id.as_str()),
            "invalid or duplicate modeling shape: {}",
            shape.di_id
        );
        ensure!(
            [shape.x, shape.y, shape.width, shape.height]
                .iter()
                .all(|value| value.is_finite() && value.abs() <= MAX_DI_COORDINATE)
                && shape.width > 0.0
                && shape.height > 0.0,
            "invalid modeling shape bounds"
        );
    }
    diagram_elements.clear();
    for edge in &diagram.modeling_edges {
        ensure!(
            valid_id(&edge.di_id)
                && all_ids.insert(&edge.di_id)
                && association_ids.contains(edge.element_id.as_str())
                && diagram_elements.insert(edge.element_id.as_str()),
            "invalid or duplicate modeling edge: {}",
            edge.di_id
        );
        ensure!(
            (2..=64).contains(&edge.waypoints.len())
                && edge.waypoints.iter().all(|point| point.x.is_finite()
                    && point.y.is_finite()
                    && point.x.abs() <= MAX_DI_COORDINATE
                    && point.y.abs() <= MAX_DI_COORDINATE),
            "invalid modeling edge waypoints"
        );
    }
    Ok(())
}

fn validate_collaboration<'a>(
    model: &'a ProcessModel,
    all_ids: &mut HashSet<&'a str>,
) -> Result<()> {
    let Some(collaboration) = &model.collaboration else {
        return Ok(());
    };
    ensure!(
        valid_id(&collaboration.id) && all_ids.insert(&collaboration.id),
        "invalid or duplicate collaboration ID"
    );
    ensure!(
        collaboration
            .name
            .as_deref()
            .is_none_or(|name| name.len() <= 256 && !name.chars().any(char::is_control)),
        "invalid collaboration name"
    );
    ensure!(
        collaboration.diagram.shapes.is_empty() && collaboration.diagram.edges.is_empty(),
        "collaboration diagram requires typed modeling DI"
    );
    let namespace = model
        .target_namespace
        .as_deref()
        .unwrap_or("https://tentaflow.app/bpmn/1");
    let mut participants = HashSet::new();
    for participant in &collaboration.participants {
        ensure!(
            valid_id(&participant.id) && all_ids.insert(&participant.id),
            "invalid or duplicate participant ID: {}",
            participant.id
        );
        ensure!(
            participant
                .name
                .as_deref()
                .is_none_or(|name| name.len() <= 256 && !name.chars().any(char::is_control)),
            "invalid participant name"
        );
        if let Some(reference) = &participant.process_ref {
            ensure!(
                reference.namespace_uri == namespace
                    && (reference.process_id == model.process_id
                        || model
                            .additional_processes
                            .iter()
                            .any(|process| process.process_id == reference.process_id)),
                "participant {} references a process outside this document",
                participant.id
            );
        }
        participants.insert(participant.id.as_str());
    }
    let nodes = all_nodes(model);
    let node_ids: HashSet<_> = nodes.iter().map(|node| node.id.as_str()).collect();
    let message_ids: HashSet<_> = model
        .messages
        .iter()
        .map(|message| message.message_id.as_str())
        .collect();
    let mut message_flows = HashSet::new();
    for flow in &collaboration.message_flows {
        ensure!(
            valid_id(&flow.id) && all_ids.insert(&flow.id),
            "invalid or duplicate message flow ID: {}",
            flow.id
        );
        ensure!(
            flow.source_ref != flow.target_ref
                && (participants.contains(flow.source_ref.as_str())
                    || node_ids.contains(flow.source_ref.as_str()))
                && (participants.contains(flow.target_ref.as_str())
                    || node_ids.contains(flow.target_ref.as_str())),
            "message flow {} references an unknown endpoint",
            flow.id
        );
        ensure!(
            flow.message_ref
                .as_deref()
                .is_none_or(|id| message_ids.contains(id)),
            "message flow {} references an unknown message",
            flow.id
        );
        message_flows.insert(flow.id.as_str());
    }
    let mut seen_shapes = HashSet::new();
    for shape in &collaboration.diagram.modeling_shapes {
        ensure!(
            valid_id(&shape.di_id)
                && all_ids.insert(&shape.di_id)
                && participants.contains(shape.element_id.as_str())
                && seen_shapes.insert(shape.element_id.as_str()),
            "invalid or duplicate participant DI shape"
        );
        ensure!(
            [shape.x, shape.y, shape.width, shape.height]
                .iter()
                .all(|value| value.is_finite() && value.abs() <= MAX_DI_COORDINATE)
                && shape.width > 0.0
                && shape.height > 0.0,
            "invalid participant DI bounds"
        );
    }
    let mut seen_edges = HashSet::new();
    for edge in &collaboration.diagram.modeling_edges {
        ensure!(
            valid_id(&edge.di_id)
                && all_ids.insert(&edge.di_id)
                && message_flows.contains(edge.element_id.as_str())
                && seen_edges.insert(edge.element_id.as_str()),
            "invalid or duplicate message-flow DI edge"
        );
        ensure!(
            (2..=64).contains(&edge.waypoints.len())
                && edge.waypoints.iter().all(|point| point.x.is_finite()
                    && point.y.is_finite()
                    && point.x.abs() <= MAX_DI_COORDINATE
                    && point.y.abs() <= MAX_DI_COORDINATE),
            "invalid message-flow DI waypoints"
        );
    }
    Ok(())
}

/// Finds structured gateway regions and their exact join or terminal exits.
pub fn gateway_pairs(
    nodes: &[ProcessNode],
    flows: &[ProcessSequenceFlow],
) -> Result<HashMap<String, GatewayPair>> {
    let link_pairs = link_pairs(nodes)?;
    let kind = |node: &ProcessNode| match node.kind {
        ProcessNodeKind::ParallelGateway => Some(GatewayKind::Parallel),
        ProcessNodeKind::InclusiveGateway { .. } => Some(GatewayKind::Inclusive),
        _ => None,
    };
    let outgoing = |id: &str| {
        flows
            .iter()
            .filter(|flow| flow.source_id == id)
            .collect::<Vec<_>>()
    };
    let incoming = |id: &str| {
        flows
            .iter()
            .filter(|flow| flow.target_id == id)
            .collect::<Vec<_>>()
    };
    let by_id = nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect::<HashMap<_, _>>();
    let joins: Vec<_> = nodes
        .iter()
        .filter(|node| kind(node).is_some() && incoming(&node.id).len() >= 2)
        .collect();
    let splits: Vec<_> = nodes
        .iter()
        .filter(|node| kind(node).is_some() && outgoing(&node.id).len() >= 2)
        .collect();
    let trace = |split: &ProcessNode, join: Option<&ProcessNode>| {
        let mut branches = BTreeMap::new();
        let mut branch_paths = Vec::new();
        for branch in outgoing(&split.id) {
            let mut seen = HashSet::new();
            let mut arrivals = BTreeSet::new();
            let mut terminals = BTreeSet::new();
            let mut pending = vec![(branch.target_id.as_str(), branch.id.as_str())];
            while let Some((node_id, arrival_id)) = pending.pop() {
                if join.is_some_and(|candidate| candidate.id == node_id) {
                    arrivals.insert(arrival_id.to_string());
                    continue;
                }
                let node = by_id.get(node_id)?;
                if matches!(node.kind, ProcessNodeKind::TerminateEnd) {
                    terminals.insert(node_id.to_string());
                    continue;
                }
                if !seen.insert(node_id) {
                    continue;
                }
                if let Some(catch_id) = link_pairs.get(node_id) {
                    pending.push((*catch_id, arrival_id));
                    continue;
                }
                let next = outgoing(node_id);
                if next.is_empty() {
                    return None;
                }
                pending.extend(
                    next.iter()
                        .map(|edge| (edge.target_id.as_str(), edge.id.as_str())),
                );
            }
            if arrivals.len() > 1 || arrivals.is_empty() && terminals.is_empty() {
                return None;
            }
            branch_paths.push(seen);
            branches.insert(
                branch.id.clone(),
                GatewayBranchExits {
                    join_incoming_edge_id: arrivals.into_iter().next(),
                    terminate_end_node_ids: terminals,
                },
            );
        }
        if branch_paths.iter().enumerate().any(|(index, path)| {
            branch_paths
                .iter()
                .skip(index + 1)
                .any(|other| !path.is_disjoint(other))
        }) {
            return None;
        }
        if let Some(join) = join {
            let arrivals = branches
                .values()
                .filter_map(|exit| exit.join_incoming_edge_id.as_ref())
                .collect::<Vec<_>>();
            if arrivals.len() != incoming(&join.id).len()
                || arrivals.iter().collect::<HashSet<_>>().len() != arrivals.len()
            {
                return None;
            }
        }
        Some(branches)
    };
    let mut pairs = HashMap::new();
    let mut used_joins = HashSet::new();
    for split in splits {
        let mut candidates = Vec::new();
        for join in &joins {
            if kind(split) == kind(join) {
                if let Some(branches) = trace(split, Some(join)) {
                    candidates.push((Some(join.id.clone()), branches));
                }
            }
        }
        if candidates.is_empty() {
            if let Some(branches) = trace(split, None) {
                candidates.push((None, branches));
            }
        }
        ensure!(candidates.len() == 1,
            "gateway split {} requires one disjoint paired join or terminal escape with unique incoming edges", split.id);
        let (join_node_id, branches) = candidates.pop().expect("one candidate checked");
        if let Some(join_id) = &join_node_id {
            ensure!(
                used_joins.insert(join_id.clone()),
                "gateway join {} is paired twice",
                join_id
            );
        }
        pairs.insert(
            split.id.clone(),
            GatewayPair {
                kind: kind(split).expect("split kind checked"),
                split_node_id: split.id.clone(),
                join_node_id,
                branches,
            },
        );
    }
    ensure!(
        used_joins.len() == joins.len(),
        "unpaired structured gateway join"
    );
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_names_are_bounded_in_bytes_and_free_of_control_characters() {
        let named = |name: &str| {
            let mut model = starter_model();
            model.nodes[0].name = name.to_owned();
            validate_model(&model)
        };
        // The designer cuts palette labels to this boundary on a character.
        assert!(named(&"ż".repeat(128)).is_ok());
        assert!(named(&format!("{}x", "ż".repeat(128))).is_err());
        assert!(named("Notes\u{0}\u{7f} › search").is_err());
        for bidi in ["\u{61C}", "\u{200E}", "\u{200F}", "\u{202A}", "\u{202B}", "\u{202C}",
            "\u{202D}", "\u{202E}", "\u{2066}", "\u{2067}", "\u{2068}", "\u{2069}"] {
            assert!(named(&format!("Notes{bidi}search")).is_err(), "U+{:04X} accepted", bidi.chars().next().unwrap() as u32);
        }
        assert!(named("Notes \u{200B} search").is_ok());
    }

    #[test]
    fn annotation_accepts_xml_text_lines_but_rejects_forbidden_controls() {
        let mut model = starter_model();
        model.modeling = Some(ProcessBodyModeling {
            text_annotations: vec![tentaflow_protocol::processes::ProcessTextAnnotation {
                id: "Note_1".into(),
                text: "First line\n\tSecond line\rThird line".into(),
            }],
            ..Default::default()
        });
        validate_model(&model).unwrap();
        model.modeling.as_mut().unwrap().text_annotations[0].text = "Forbidden\0control".into();
        assert!(validate_model(&model)
            .unwrap_err()
            .to_string()
            .contains("invalid annotation text"));
    }

    #[test]
    fn starter_publishes_and_a_flow_out_of_its_end_is_rejected() {
        let model = starter_model();
        validate_model(&model).unwrap();
        let mut cyclic = model;
        cyclic
            .sequence_flows
            .push(tentaflow_protocol::processes::ProcessSequenceFlow {
                call_start_node_id: None,
                id: "Flow_2".into(),
                source_id: "End_1".into(),
                target_id: "Start_1".into(),
                condition: None,
            });
        assert!(validate_model(&cyclic).is_err());
    }

    #[test]
    fn diagram_rejects_huge_finite_bounds_and_waypoints() {
        use tentaflow_protocol::processes::{ProcessEdgeDiagram, ProcessPoint, ProcessShape};

        let mut model = starter_model();
        model.diagram.shapes.push(ProcessShape {
            element_id: "Start_1".into(),
            x: 25.0,
            y: 30.0,
            width: 40.0,
            height: 35.0,
        });
        model.diagram.edges.push(ProcessEdgeDiagram {
            sequence_flow_id: "Flow_1".into(),
            waypoints: vec![
                ProcessPoint { x: 65.0, y: 47.0 },
                ProcessPoint { x: 100.0, y: 47.0 },
            ],
        });
        validate_model(&model).unwrap();
        model.diagram.shapes[0].x = 1e300;
        assert!(validate_model(&model).is_err());
        model.diagram.shapes[0].x = 25.0;
        model.diagram.edges[0].waypoints[1].y = -1e300;
        assert!(validate_model(&model).is_err());
    }

}
