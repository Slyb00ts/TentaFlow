// ===== File: services/config_bundle/process.rs - a process of a bundle: what its steps point at and what changes in it =====
//
// A person who imports a process sees its steps and, for each, the same groups
// of settings the editor has: who does it, the form, the deadline. The model
// behind them is far too detailed to be shown setting by setting.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{json, Value};
use tentaflow_protocol::processes::{
    ActivityVerification, ProcessCallTarget, ProcessMessageTargetSpec, ProcessModel, ProcessNode,
    ProcessNodeKind, ProcessPeopleRule, ProcessTaskWho, ProcessUnitSource, ServiceImplementation,
};

use super::compare::Change;
use super::items::{Item, Need};
use super::references::{
    Reference, Settings, ADDONS, AGENTS, FLOWS, FORMS, PROCESSES, PROCESS_VERSIONS, ROLES, UNITS,
    UNIT_TYPES, USERS,
};
use super::secrets;
use crate::processes::model::all_nodes;

const PEOPLE: &str = "people";
const FORM: &str = "form";
const DEADLINE: &str = "deadline";
const ACTION: &str = "action";
const CHECK: &str = "check";
const CALLED: &str = "called";
const MESSAGE: &str = "message";
const DATA: &str = "data";
const TIME: &str = "time";
const REPEAT: &str = "repeat";
const REST: &str = "rest";

/// Which group a setting of a step belongs to.
const GROUPS: [(&str, &str); 30] = [
    ("assignee_user_id", PEOPLE),
    ("who", PEOPLE),
    ("instructions", FORM),
    ("sees", FORM),
    ("sections", FORM),
    ("form", FORM),
    ("outcomes", FORM),
    ("outcome_variable", FORM),
    ("due", DEADLINE),
    ("flow_id", ACTION),
    ("implementation", ACTION),
    ("result_expression", ACTION),
    ("script", ACTION),
    ("verification", CHECK),
    ("called_definition_id", CALLED),
    ("called_version", CALLED),
    ("called_element", CALLED),
    ("local_body", CALLED),
    ("message_ref", MESSAGE),
    ("target", MESSAGE),
    ("correlation_expression", MESSAGE),
    ("payload_expression", MESSAGE),
    ("ttl_seconds", MESSAGE),
    ("signal_ref", MESSAGE),
    ("input_mapping", DATA),
    ("output_mapping", DATA),
    ("variables", DATA),
    ("timer", TIME),
    ("timeout_seconds", TIME),
    ("retry", TIME),
];

/// The model an item carries.
pub fn model(item: &Item) -> Result<ProcessModel> {
    Ok(serde_json::from_value(item.data["model"].clone())?)
}

/// One thing a step names, with the group of settings that names it.
struct Pointer {
    group: &'static str,
    source: &'static str,
    id: String,
}

/// The rules in force: with steps by amount the single rule is not used.
fn rules(who: &ProcessTaskWho) -> Vec<&ProcessPeopleRule> {
    match &who.amount {
        Some(amount) => amount.steps.iter().map(|step| &step.rule).collect(),
        None => vec![&who.rule],
    }
}

fn pointers(node: &ProcessNode, settings: &Settings) -> Vec<Pointer> {
    let mut found = Vec::new();
    let mut add = |group, source, id: &str| {
        if !id.is_empty() {
            let id = id.to_string();
            found.push(Pointer { group, source, id });
        }
    };
    match &node.kind {
        ProcessNodeKind::UserTask {
            assignee_user_id,
            work,
            ..
        } => {
            add(
                PEOPLE,
                USERS,
                assignee_user_id.as_deref().unwrap_or_default(),
            );
            for rule in work.iter().flat_map(|work| rules(&work.who)) {
                let unit = match rule {
                    ProcessPeopleRule::Person { user_id } => {
                        add(PEOPLE, USERS, user_id);
                        continue;
                    }
                    ProcessPeopleRule::RoleInUnit { role_id, unit } => {
                        add(PEOPLE, ROLES, role_id);
                        unit
                    }
                    ProcessPeopleRule::UnitHead { unit } => unit,
                    _ => continue,
                };
                match unit {
                    ProcessUnitSource::Fixed { unit_id } => add(PEOPLE, UNITS, unit_id),
                    ProcessUnitSource::StarterUnit {
                        type_id: Some(type_id),
                    } => add(PEOPLE, UNIT_TYPES, type_id),
                    _ => {}
                }
            }
        }
        ProcessNodeKind::ManualTask {
            assignee_user_id, ..
        } => {
            add(
                PEOPLE,
                USERS,
                assignee_user_id.as_deref().unwrap_or_default(),
            );
        }
        ProcessNodeKind::ServiceTask {
            flow_id,
            implementation,
            verification,
            ..
        } => {
            match implementation {
                ServiceImplementation::Flow => add(ACTION, FLOWS, flow_id),
                ServiceImplementation::AddonTool { addon_id, .. } => add(ACTION, ADDONS, addon_id),
                ServiceImplementation::Agent { agent_id, .. } => add(ACTION, AGENTS, agent_id),
                ServiceImplementation::Block { node_type, config } => {
                    for (source, id) in settings.of_block(node_type, config) {
                        add(ACTION, source, &id);
                    }
                }
                ServiceImplementation::Unbound { .. } => {}
            }
            match verification {
                ActivityVerification::Test { flow_id, .. } => add(CHECK, FLOWS, flow_id),
                ActivityVerification::Critic { agent_id, .. } => add(CHECK, AGENTS, agent_id),
                _ => {}
            }
        }
        ProcessNodeKind::CallActivity(call) => {
            if let ProcessCallTarget::PublishedBody {
                definition_id,
                version,
                ..
            } = &call.target
            {
                add(
                    CALLED,
                    PROCESS_VERSIONS,
                    &format!("{definition_id}@{version}"),
                );
            }
        }
        ProcessNodeKind::MessageThrow { target, .. } | ProcessNodeKind::SendTask { target, .. } => {
            let (ProcessMessageTargetSpec::Start { definition_id, .. }
            | ProcessMessageTargetSpec::Catch { definition_id, .. }) = target;
            add(MESSAGE, PROCESSES, definition_id);
        }
        _ => {}
    }
    found
}

/// The type of a step the way the console calls it: `UserTask` is `bpmn_user_task`.
fn kind_of(node: &ProcessNode) -> String {
    let kind = serde_json::to_value(&node.kind).unwrap_or_default();
    let name = match &kind {
        Value::Object(kind) => kind.keys().next().map(String::as_str),
        kind => kind.as_str(),
    };
    let mut out = "bpmn".to_string();
    for letter in name.unwrap_or_default().chars() {
        if letter.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(letter.to_ascii_lowercase());
    }
    out
}

/// What the process names that may not be on another server.
pub fn references(model: &ProcessModel, settings: &Settings) -> Vec<Reference> {
    let mut found: Vec<Reference> = Vec::new();
    let form = model.application.as_ref();
    found.extend(form.map(|form| Reference {
        source: FORMS,
        value: format!("{}/{}", form.addon_id, form.form_id),
        block: String::new(),
        block_kind: String::new(),
    }));
    for node in all_nodes(model) {
        for Pointer { source, id, .. } in pointers(node, settings) {
            let reference = Reference {
                source,
                value: id,
                block: node.name.clone(),
                block_kind: kind_of(node),
            };
            if !found.contains(&reference) {
                found.push(reference);
            }
        }
    }
    found
}

/// The secrets the steps wait for, and the values the process starts with.
pub fn missing_secrets(model: &ProcessModel) -> Vec<Need> {
    let bodies = model
        .additional_processes
        .iter()
        .map(|body| &body.variables);
    let starts = std::iter::once(&model.variables).chain(bodies);
    let mut needs: Vec<Need> = starts
        .flat_map(|values| secrets::missing_in(&json!(values), "", ""))
        .collect();
    for node in all_nodes(model) {
        let settings = json!(grouped(node));
        needs.extend(secrets::missing_in(&settings, &node.name, &kind_of(node)));
    }
    needs
}

/// The settings of a step by group; the steps inside it are compared on their own.
fn grouped(node: &ProcessNode) -> BTreeMap<&'static str, BTreeMap<String, Value>> {
    let mut groups: BTreeMap<_, BTreeMap<String, Value>> = BTreeMap::new();
    let mut put = |key: &str, value: Value| {
        let group = GROUPS
            .iter()
            .find(|(name, _)| *name == key)
            .map_or(REST, |(_, group)| *group);
        groups
            .entry(group)
            .or_default()
            .insert(key.to_string(), value);
    };
    let kind = serde_json::to_value(&node.kind).unwrap_or_default();
    let fields = kind
        .as_object()
        .and_then(|kind| kind.values().next())
        .and_then(Value::as_object);
    for (key, value) in fields.into_iter().flatten() {
        match (key.as_str(), value) {
            ("work", Value::Object(work)) => {
                work.iter().for_each(|(key, value)| put(key, value.clone()))
            }
            ("work", _) => {}
            ("body", body) => put("variables", body["variables"].clone()),
            (key, value) => put(key, value.clone()),
        }
    }
    if let Some(repeat) = &node.repeat {
        groups
            .entry(REPEAT)
            .or_default()
            .insert("repeat".to_string(), json!(repeat));
    }
    if let Some(io) = &node.activity_io {
        groups
            .entry(DATA)
            .or_default()
            .insert("activity_io".to_string(), json!(io));
    }
    groups
}

/// A difference whose two sides would say nothing to a reader.
fn marked(part: &str, kind: &str, field: &str) -> Change {
    Change {
        part: part.to_string(),
        kind: kind.to_string(),
        field: field.to_string(),
        before: Some(String::new()),
        after: Some(String::new()),
    }
}

/// `before` and `after` where they differ to a reader, the bare fact where they do not.
fn between(part: &str, kind: &str, field: &str, before: String, after: String) -> Change {
    let mut change = marked(part, kind, field);
    if before != after {
        let text = |text: String| Some(text).filter(|text| !text.is_empty());
        (change.before, change.after) = (text(before), text(after));
    }
    change
}

fn whole(part: &str, kind: &str, removed: bool) -> Change {
    let there = Some(String::new());
    let (before, after) = if removed {
        (there, None)
    } else {
        (None, there)
    };
    Change {
        before,
        after,
        ..marked(part, kind, "")
    }
}

/// Every arrow of the process without its number, which each drawing makes up anew.
fn arrows(model: &ProcessModel) -> Vec<String> {
    let mut flows: Vec<_> = model.sequence_flows.iter().collect();
    flows.extend(
        model
            .additional_processes
            .iter()
            .flat_map(|body| &body.sequence_flows),
    );
    for node in all_nodes(model) {
        if let ProcessNodeKind::SubProcess { body, .. } = &node.kind {
            flows.extend(&body.sequence_flows);
        }
    }
    let ends = |flow: &tentaflow_protocol::processes::ProcessSequenceFlow| {
        json!([
            flow.source_id,
            flow.target_id,
            flow.condition,
            flow.call_start_node_id
        ])
        .to_string()
    };
    let mut arrows: Vec<String> = flows.into_iter().map(ends).collect();
    arrows.sort();
    arrows
}

/// What an import would change in a process. `name` says what a server calls a
/// thing, by its source and id.
pub fn changes(
    before: &Item,
    after: &Item,
    settings: &Settings,
    name: &dyn Fn(&'static str, &str) -> Option<String>,
) -> Result<Vec<Change>> {
    let (old, new) = (model(before)?, model(after)?);
    let mut out = super::compare::values(
        &json!({ "name": before.data["name"], "description": before.data["description"] }),
        &json!({ "name": after.data["name"], "description": after.data["description"] }),
    );
    let (old_steps, new_steps) = (all_nodes(&old), all_nodes(&new));
    // A step that became another kind of step is another step.
    let same = |a: &ProcessNode, b: &ProcessNode| a.id == b.id && kind_of(a) == kind_of(b);
    for step in &old_steps {
        let kind = kind_of(step);
        let Some(held) = new_steps.iter().find(|held| same(step, held)) else {
            out.push(whole(&step.name, &kind, true));
            continue;
        };
        if step.name != held.name {
            out.push(between(
                &held.name,
                &kind,
                "name",
                step.name.clone(),
                held.name.clone(),
            ));
        }
        let (was, will) = (grouped(step), grouped(held));
        let named = |step: &ProcessNode, group: &str| {
            let pointers = pointers(step, settings).into_iter();
            let names = pointers
                .filter(|pointer| pointer.group == group)
                .filter_map(|pointer| name(pointer.source, &pointer.id));
            names.collect::<Vec<_>>().join(", ")
        };
        let mut groups: Vec<_> = was.keys().chain(will.keys()).copied().collect();
        groups.sort_unstable();
        groups.dedup();
        for group in groups
            .into_iter()
            .filter(|group| was.get(group) != will.get(group))
        {
            out.push(between(
                &held.name,
                &kind,
                group,
                named(step, group),
                named(held, group),
            ));
        }
    }
    for step in new_steps
        .iter()
        .filter(|step| !old_steps.iter().any(|held| same(held, step)))
    {
        out.push(whole(&step.name, &kind_of(step), false));
    }
    let (was, will) = (arrows(&old), arrows(&new));
    if was != will {
        out.push(between(
            "",
            "",
            "edges",
            was.len().to_string(),
            will.len().to_string(),
        ));
    }
    for field in &old.fields {
        match new.fields.iter().find(|held| held.id == field.id) {
            None => out.push(whole(&field.name, "", true)),
            Some(held) if held != field => out.push(marked(&held.name, "", "form_field")),
            Some(_) => {}
        }
    }
    for field in new
        .fields
        .iter()
        .filter(|field| !old.fields.iter().any(|held| held.id == field.id))
    {
        out.push(whole(&field.name, "", false));
    }
    if old.application != new.application {
        let form = |model: &ProcessModel| {
            let form = model.application.as_ref();
            form.and_then(|form| name(FORMS, &format!("{}/{}", form.addon_id, form.form_id)))
                .unwrap_or_default()
        };
        out.push(between("", "", "application", form(&old), form(&new)));
    }
    for (field, read) in REST_OF_MODEL {
        if read(&old) != read(&new) {
            out.push(marked("", "", field));
        }
    }
    if out.is_empty() && old != new {
        out.push(marked("", "", "layout"));
    }
    Ok(out)
}

/// The parts of a model that belong to no step.
const REST_OF_MODEL: [(&str, fn(&ProcessModel) -> Value); 3] = [
    ("start_data", |model| {
        let bodies = model
            .additional_processes
            .iter()
            .map(|body| &body.variables);
        json!([model.variables, bodies.collect::<Vec<_>>()])
    }),
    ("calendar", |model| {
        let bodies = model.additional_processes.iter();
        let bodies = bodies.map(|body| json!([body.timer_timezone, body.work_calendar]));
        json!([
            model.timer_timezone,
            model.work_calendar,
            bodies.collect::<Vec<_>>()
        ])
    }),
    ("messages", |model| {
        json!([
            model.messages,
            model.errors,
            model.escalations,
            model.signals
        ])
    }),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::model::starter_model;

    fn person(user_id: &str) -> ProcessNodeKind {
        ProcessNodeKind::UserTask {
            assignee_user_id: Some(user_id.into()),
            output_mapping: Default::default(),
            work: None,
        }
    }

    fn service(flow_id: &str, timeout_seconds: u32) -> ProcessNodeKind {
        serde_json::from_value(json!({ "ServiceTask": {
            "flow_id": flow_id, "input_mapping": {}, "output_mapping": {},
            "verification": "Human", "timeout_seconds": timeout_seconds,
        }}))
        .unwrap()
    }

    fn item(steps: &[(&str, &str, ProcessNodeKind)], edit: impl Fn(&mut ProcessModel)) -> Item {
        let mut model = starter_model();
        for (id, name, kind) in steps {
            model.nodes.push(ProcessNode {
                id: id.to_string(),
                name: name.to_string(),
                kind: kind.clone(),
                repeat: None,
                activity_io: None,
            });
        }
        edit(&mut model);
        let data = json!({ "name": "Faktura", "description": "", "model": model });
        serde_json::from_value(json!({
            "kind": "process", "key": "p", "name": "Faktura", "data": data,
        }))
        .unwrap()
    }

    #[test]
    fn a_changed_process_names_its_steps_and_what_about_them_changes() {
        let settings = Settings::read(&crate::db::init(std::path::Path::new(":memory:")).unwrap());
        let settings = settings.unwrap();
        let name = |source: &'static str, id: &str| {
            let known = [
                (USERS, "u-1", "Anna"),
                (USERS, "u-2", "Jan"),
                (FLOWS, "f-1", "Opis"),
            ];
            let mut known = known.into_iter();
            known
                .find(|(kind, held, _)| (*kind, *held) == (source, id))
                .map(|held| held.2.into())
        };
        let changes = |before: &Item, after: &Item| {
            let found = changes(before, after, &settings, &name)
                .unwrap()
                .into_iter();
            found
                .map(|change| {
                    let side = |side: Option<String>| side.unwrap_or_else(|| "-".into());
                    let (before, after) = (side(change.before), side(change.after));
                    let Change {
                        part, kind, field, ..
                    } = change;
                    format!("{part}|{kind}|{field}|{before}|{after}")
                })
                .collect::<Vec<_>>()
        };
        let before = item(
            &[
                ("a", "Sprawdź", person("u-1")),
                ("b", "Opisz", service("f-1", 10)),
                ("c", "Zadzwoń", person("u-1")),
            ],
            |_| {},
        );
        let after = item(
            &[
                ("a", "Sprawdź fakturę", person("u-2")),
                ("b", "Opisz", service("f-1", 60)),
                ("d", "Wyślij", service("f-1", 10)),
            ],
            |model| {
                model.sequence_flows[0].condition = Some("vars.kwota > 5".into());
                model.variables.insert("kwota".into(), json!(5));
            },
        );
        assert_eq!(
            changes(&before, &after),
            [
                "Sprawdź fakturę|bpmn_user_task|name|Sprawdź|Sprawdź fakturę",
                "Sprawdź fakturę|bpmn_user_task|people|Anna|Jan",
                // No reader gains anything from the numbers behind it.
                "Opisz|bpmn_service_task|time||",
                "Zadzwoń|bpmn_user_task|||-",
                "Wyślij|bpmn_service_task||-|",
                "||edges||",
                "||start_data||",
            ]
        );
        let moved = item(
            &[
                ("a", "Sprawdź", person("u-1")),
                ("b", "Opisz", service("f-1", 10)),
                ("c", "Zadzwoń", person("u-1")),
            ],
            |model| {
                let shape =
                    json!({ "element_id": "a", "x": 5.0, "y": 5.0, "width": 9.0, "height": 9.0 });
                model
                    .diagram
                    .shapes
                    .push(serde_json::from_value(shape).unwrap());
            },
        );
        assert_eq!(changes(&before, &moved), ["||layout||"]);
        assert_eq!(changes(&before, &before), Vec::<String>::new());
    }
}
