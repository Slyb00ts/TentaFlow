// ===== File: flow_engine/node_adapters/hl7_message.rs - block "hl7_message": reads, changes and makes HL7 v2 messages =====
//
// Between blocks a message is text and MSH-18 only says in which letters it goes out:
// whoever takes it from the wire decodes it, whoever sends it encodes it.
//
// `read` gives the chosen values as fields with the author's names, or puts them in the
// variables and hands the message on. The message itself stays with the run as an
// artifact, so a later block can change it although only its fields came here.
//
// Every value comes from an expression over the message of the flow. `item` is one
// element of the list a repeated segment is made from.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use tentaflow_health::hl7v2::{
    self, check, messages_of, Definitions, Kind, Message, Path, Problem, Which, VERSIONS,
};

use super::health::{self, Refusal};
use super::settings::{require, SettingsError};
use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, validate_syntax, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub const NODE_TYPE: &str = "hl7_message";
/// Under which the message stays with the run.
const MESSAGE: &str = "hl7_message";
/// Under which the values of a repeated segment read the element it is made from.
const ITEM: &str = "item";
/// The longest control number version 2.5.1 allows.
const ID_CHARS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Read,
    Change,
    Create,
    /// A file with several messages into a list of them.
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Pass {
    Fields,
    /// The message goes on, the fields are variables of the flow.
    Message,
}

/// A name in the flow for a place in the message.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Field {
    name: String,
    place: String,
}

/// One row for every segment of a name.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Rows {
    name: String,
    segment: String,
    fields: Vec<Field>,
}

/// A place in the message and the expression that gives its value.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Entry {
    place: String,
    value: String,
}

/// A segment for every element of the list `from`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Segments {
    segment: String,
    from: String,
    set: Vec<Entry>,
}

/// The block's configuration, as the editor stores it.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct Settings {
    action: Action,
    /// Absent it is on for a message made here and off for one of another system.
    check: Option<bool>,
    fields: Vec<Field>,
    lists: Vec<Rows>,
    pass: Pass,
    version: String,
    /// The code and the event: `ADT^A01`.
    kind: String,
    remove: Vec<String>,
    set: Vec<Entry>,
    add: Vec<Segments>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            action: Action::Read,
            check: None,
            fields: Vec::new(),
            lists: Vec::new(),
            pass: Pass::Fields,
            version: VERSIONS[0].into(),
            kind: String::new(),
            remove: Vec::new(),
            set: Vec::new(),
            add: Vec::new(),
        }
    }
}

/// The settings with every place read, so what passes here fails only on a message.
#[derive(Debug)]
struct Work {
    is_checked: bool,
    task: Task,
}

#[derive(Debug)]
enum Task {
    Read {
        fields: Vec<(String, Path)>,
        lists: Vec<(String, Vec<(String, Path)>)>,
        pass: Pass,
    },
    Write {
        /// Version, code, event and structure of a new message.
        new: Option<[String; 4]>,
        remove: Vec<String>,
        set: Vec<(Path, String)>,
        add: Vec<Added>,
    },
    Split,
}

#[derive(Debug)]
struct Added {
    segment: String,
    from: String,
    /// The expressions give a list each: the value of every element.
    set: Vec<(Path, String)>,
}

/// Refuses at save what no message could make work.
pub fn check_settings(config: &Value) -> Result<(), SettingsError> {
    Work::of(config).map(|_| ())
}

/// The expressions the block works out, with their places, and the names each may read
/// besides those every expression can. Settings of an action the author gave up stay in
/// the form and are not read.
pub fn expressions(config: &Value) -> Vec<(String, &str, &'static [&'static str])> {
    if !matches!(config["action"].as_str(), Some("change" | "create")) {
        return Vec::new();
    }
    fn entries<'a>(
        of: &'a Value,
        extra: &'static [&'static str],
    ) -> impl Iterator<Item = (String, &'a str, &'static [&'static str])> {
        let entries = of["set"].as_array().into_iter().flatten();
        entries.filter_map(move |entry| {
            let place = entry["place"].as_str().unwrap_or_default();
            Some((place.to_string(), entry["value"].as_str()?, extra))
        })
    }
    let mut found: Vec<_> = entries(config, &[]).collect();
    for added in config["add"].as_array().into_iter().flatten() {
        let segment = added["segment"].as_str().unwrap_or_default();
        let from = added["from"].as_str();
        found.extend(from.map(|from| (segment.to_string(), from, &[] as &[&str])));
        found.extend(entries(added, &[ITEM]));
    }
    found
}

fn segment_name(name: &str) -> Result<String, SettingsError> {
    let name = name.trim().to_ascii_uppercase();
    match format!("{name}-1").parse::<Path>() {
        Ok(path) if path.segment == name => Ok(name),
        _ => Err(SettingsError::about(
            name,
            "segment",
            "a segment is named by three letters or digits, such as PID",
        )),
    }
}

/// A place inside `segment`, or anywhere when it is not given.
fn place(text: &str, segment: Option<&str>) -> Result<Path, SettingsError> {
    let is_chosen = !text.trim().is_empty();
    require(
        is_chosen,
        "place_empty",
        "a row has no place in the message",
    )?;
    let wrong = |says: &str| SettingsError::about(text, "place", format!("\"{text}\": {says}"));
    let path: Path = text.parse().map_err(|e| wrong(&format!("{e}")))?;
    match segment {
        Some(segment) if path.segment != segment || path.occurrence != Which::First => {
            Err(wrong(&format!("the place does not begin with {segment}-")))
        }
        _ => Ok(path),
    }
}

fn named(
    fields: &[Field],
    segment: Option<&str>,
    taken: &mut BTreeSet<String>,
) -> Result<Vec<(String, Path)>, SettingsError> {
    let mut read = Vec::new();
    for field in fields {
        let path = place(&field.place, segment)?;
        read.push((unused(&field.name, &field.place, taken)?, path));
    }
    Ok(read)
}

fn unused(name: &str, what: &str, taken: &mut BTreeSet<String>) -> Result<String, SettingsError> {
    let name = name.trim();
    if name.is_empty() {
        let says = format!("{what} has no name in the flow");
        return Err(SettingsError::about(what, "name_empty", says));
    }
    if !taken.insert(name.to_string()) {
        let says = format!("two fields have the name \"{name}\"");
        return Err(SettingsError::about(name, "name_taken", says));
    }
    Ok(name.to_string())
}

fn written(
    entries: &[Entry],
    segment: Option<&str>,
    expression: impl Fn(&str) -> String,
) -> Result<Vec<(Path, String)>, SettingsError> {
    let mut read = Vec::new();
    for Entry { place: at, value } in entries {
        let path = place(at, segment)?;
        let is_sign = path.segment == "MSH" && path.field <= 2;
        if is_sign || [path.occurrence, path.repetition].contains(&Which::Every) {
            let says = format!("\"{at}\" is no place a value can be written to");
            return Err(SettingsError::about(at, "place", says));
        }
        if value.trim().is_empty() {
            let says = format!("{at} has no value");
            return Err(SettingsError::about(at, "value_empty", says));
        }
        let expression = expression(value);
        validate_syntax(&expression, None)
            .map_err(|e| SettingsError::about(at, "expression", format!("{at}: {e}")))?;
        read.push((path, expression));
    }
    Ok(read)
}

impl Work {
    fn of(config: &Value) -> Result<Self, SettingsError> {
        let settings: Settings = serde_json::from_value(config.clone()).map_err(|e| {
            SettingsError::new("value", format!("a setting has a wrong value: {e}"))
        })?;
        let is_checked = settings.check.unwrap_or(settings.action == Action::Create);
        let task = match settings.action {
            Action::Split => Task::Split,
            Action::Read => settings.reading(is_checked)?,
            Action::Change | Action::Create => settings.writing()?,
        };
        Ok(Self { is_checked, task })
    }
}

impl Settings {
    fn reading(self, is_checked: bool) -> Result<Task, SettingsError> {
        require(
            !(self.fields.is_empty() && self.lists.is_empty()) || is_checked,
            "nothing",
            "choose what to read from the message",
        )?;
        let mut taken = BTreeSet::new();
        let fields = named(&self.fields, None, &mut taken)?;
        let mut lists = Vec::new();
        for list in &self.lists {
            let segment = segment_name(&list.segment)?;
            let name = unused(&list.name, &segment, &mut taken)?;
            if list.fields.is_empty() {
                let says = format!("choose what to read from the segments {segment}");
                return Err(SettingsError::about(segment, "list_empty", says));
            }
            lists.push((
                name,
                named(&list.fields, Some(&segment), &mut BTreeSet::new())?,
            ));
        }
        Ok(Task::Read {
            fields,
            lists,
            pass: self.pass,
        })
    }

    fn writing(self) -> Result<Task, SettingsError> {
        let new = (self.action == Action::Create).then(|| self.new_message());
        let mut remove = Vec::new();
        for name in &self.remove {
            remove.push(segment_name(name)?);
        }
        let set = written(&self.set, None, str::to_string)?;
        let mut add = Vec::new();
        for Segments {
            segment,
            from,
            set: entries,
        } in &self.add
        {
            let segment = segment_name(segment)?;
            if from.trim().is_empty() || entries.is_empty() {
                let says = format!(
                    "choose the list the segments {segment} are made from and what stands in them"
                );
                return Err(SettingsError::about(segment, "list_empty", says));
            }
            let each = |value: &str| format!("({from}).map({ITEM}, {value})");
            let set = written(entries, Some(&segment), each)?;
            add.push(Added {
                segment,
                from: from.clone(),
                set,
            });
        }
        Ok(Task::Write {
            new: new.transpose()?,
            remove,
            set,
            add,
        })
    }

    fn new_message(&self) -> Result<[String; 4], SettingsError> {
        let version = self.version.trim();
        let definitions = Definitions::of(version)
            .ok_or_else(|| SettingsError::new("version", "choose the version of HL7"))?;
        let kind = self.kind.trim();
        require(
            !kind.is_empty(),
            "kind_empty",
            "choose the kind of the message",
        )?;
        let (code, event) = kind.split_once('^').unwrap_or((kind, ""));
        let structure = definitions.structure(code, event).ok_or_else(|| {
            let says = format!("HL7 {version} has no message \"{kind}\"; write it like ADT^A01");
            SettingsError::about(kind, "kind", says)
        })?;
        Ok([version, code, event, structure].map(String::from))
    }
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self {
            problems: vec![json!(problem)],
            ..Self::new("unreadable", problem.to_string())
        }
    }
}

/// Whether a text is meant to be a message, or a file of them.
fn begins_like_one(text: &str) -> bool {
    let text = text.trim_start_matches('\u{FEFF}').trim_ascii_start();
    ["MSH", "FHS", "BHS"]
        .iter()
        .any(|name| text.starts_with(name))
}

/// The message the block works on: what came in, a file with it, or the message an
/// earlier block left when what came in are only its fields.
async fn message_text(input: &FlowEnvelope, ctx: &ExecutionContext) -> Result<String, Refusal> {
    let text = match &input.payload {
        FlowValue::Text(text) | FlowValue::Json(Value::String(text)) => Some(text),
        FlowValue::Other { blob_ref, .. } => {
            let unread = |_| Refusal::new("no_message", "the file could not be read");
            let file = ctx.blobs.get(blob_ref).await.map_err(unread)?;
            return Ok(hl7v2::decode(&file, None)?.0);
        }
        _ => None,
    };
    let left = input.artifacts.get(MESSAGE).and_then(FlowValue::as_text);
    match (text, left) {
        (Some(text), _) if begins_like_one(text) => Ok(text.clone()),
        (_, Some(left)) => Ok(left.to_string()),
        (Some(_), None) => Err(Problem::new("", hl7v2::Rule::NotAMessage).into()),
        (None, None) => Err(Refusal::new(
            "no_message",
            "what came to the block is no HL7 message, and no block before it had one",
        )),
    }
}

/// The only message of a text; with several, nobody could say which one is meant.
fn only_message(text: &str) -> Result<&str, Refusal> {
    match messages_of(text)[..] {
        [one] => Ok(one),
        [] => Err(Problem::new("", hl7v2::Rule::NotAMessage).into()),
        [..] => Err(Refusal::new(
            "several",
            "the file has several messages; split it into messages first",
        )),
    }
}

fn require_valid(message: &Message) -> Result<(), Refusal> {
    let problems = check(message);
    if problems.iter().all(|problem| problem.rule.is_a_remark()) {
        return Ok(());
    }
    Err(Refusal {
        problems: problems.iter().map(|problem| json!(problem)).collect(),
        ..Refusal::new("not_valid", "the message breaks the rules of HL7")
    })
}

fn values(
    message: &Message,
    fields: &[(String, Path)],
    lists: &[(String, Vec<(String, Path)>)],
) -> Map<String, Value> {
    let mut read = Map::new();
    for (name, path) in fields {
        read.insert(name.clone(), message.get(path).unwrap_or_default());
    }
    for (name, fields) in lists {
        let mut rows = Vec::new();
        for (column, path) in fields {
            let every = Path {
                occurrence: Which::Every,
                ..path.clone()
            };
            let values = message.get(&every);
            let values = values.and_then(|values| values.as_array().cloned());
            for (at, value) in values.unwrap_or_default().into_iter().enumerate() {
                if rows.len() == at {
                    rows.push(Map::new());
                }
                rows[at].insert(column.clone(), value);
            }
        }
        read.insert(name.clone(), rows.into());
    }
    read
}

fn worked_out(expression: &str, scope: &ExprScope, place: &str) -> Result<Value, Refusal> {
    // What went wrong may quote the message, so only the place is named.
    evaluate(expression, scope, None).map_err(|_| Refusal {
        problems: vec![json!({ "place": place })],
        ..Refusal::new(
            "value",
            format!("the value for {place} could not be worked out"),
        )
    })
}

fn write(message: &mut Message, path: &Path, value: &Value) -> Result<(), Refusal> {
    message.set(path, value).map_err(|problem| Refusal {
        code: "not_written",
        ..problem.into()
    })
}

/// Adds a segment for every element of the list and numbers those the standard numbers.
fn add_segments(message: &mut Message, added: &Added, scope: &ExprScope) -> Result<(), Refusal> {
    let Added { segment, from, set } = added;
    // By itself first: a list that is none would be told as a wrong value of its segment.
    let Value::Array(items) = worked_out(from, scope, segment)? else {
        return Err(Refusal {
            problems: vec![json!({ "place": segment })],
            ..Refusal::new(
                "no_list",
                format!("what the segments {segment} are made from is no list"),
            )
        });
    };
    let mut columns = Vec::new();
    for (path, expression) in set {
        let values = worked_out(expression, scope, &path.to_string())?;
        columns.push((path, values));
    }
    let definitions = Definitions::of(&message.text("MSH-12")).or(Definitions::of(VERSIONS[0]));
    let is_numbered = definitions.is_some_and(|known| known.is_numbered(segment))
        && !set.iter().any(|(path, _)| path.field == 1);
    for at in 0..items.len() {
        // A value for the next segment of a name puts it after the last one.
        let number = message.count(segment) + 1;
        if is_numbered {
            let first = Path {
                segment: segment.clone(),
                occurrence: Which::At(number),
                field: 1,
                repetition: Which::First,
                component: None,
                subcomponent: None,
            };
            write(message, &first, &json!(number))?;
        }
        for (path, values) in &columns {
            let place = Path {
                occurrence: Which::At(number),
                ..(*path).clone()
            };
            write(message, &place, &values[at])?;
        }
    }
    Ok(())
}

/// The time of now as the standard writes it, with the zone.
fn now(ctx: &ExecutionContext) -> String {
    let now = chrono::DateTime::from_timestamp_millis(ctx.clock.now_ms() as i64);
    let now = now.unwrap_or_default().with_timezone(&chrono::Local);
    now.format("%Y%m%d%H%M%S%z").to_string()
}

fn new_message(new: &[String; 4], ctx: &ExecutionContext) -> Result<Message, Refusal> {
    let [version, code, event, structure] = new;
    let kind = Kind {
        code,
        event,
        structure,
    };
    let id = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    Ok(Message::new(version, kind, &now(ctx), &id[..ID_CHARS])?)
}

async fn run(
    work: &Work,
    input: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope, Refusal> {
    let mut out = input.clone();
    match &work.task {
        Task::Split => {
            let text = message_text(input, ctx).await?;
            let messages: Vec<Value> = messages_of(&text).into_iter().map(Value::from).collect();
            Ok(health::done(out, FlowValue::Json(messages.into())))
        }
        Task::Read {
            fields,
            lists,
            pass,
        } => {
            let text = message_text(input, ctx).await?;
            let text = only_message(&text)?;
            let message = Message::read_text(text)?;
            if work.is_checked {
                require_valid(&message)?;
            }
            let kept = FlowValue::Text(text.to_string());
            let read = values(&message, fields, lists);
            out.artifacts.insert(MESSAGE.into(), kept.clone());
            if *pass == Pass::Fields {
                return Ok(health::done(out, FlowValue::Json(read.into())));
            }
            for (name, value) in read {
                let value = match value {
                    Value::String(text) => FlowValue::Text(text),
                    other => FlowValue::Json(other),
                };
                out.variables.insert(name, value);
            }
            Ok(health::done(out, kept))
        }
        Task::Write {
            new,
            remove,
            set,
            add,
        } => {
            let mut message = match new {
                Some(new) => new_message(new, ctx)?,
                None => Message::read_text(only_message(&message_text(input, ctx).await?)?)?,
            };
            for segment in remove {
                message.remove(segment);
            }
            let scope = ExprScope {
                vars: &input.variables,
                payload: &input.payload,
                artifacts: &input.artifacts,
                meta: &input.meta,
                extras: &[],
            };
            for (path, expression) in set {
                let value = worked_out(expression, &scope, &path.to_string())?;
                write(&mut message, path, &value)?;
            }
            for added in add {
                add_segments(&mut message, added, &scope)?;
            }
            let text = message.write();
            // Read again: the message may now name other letters, and those it holds must
            // be among them.
            let message = Message::read_text(&text)?;
            message.encode().map_err(|problem| Refusal {
                code: "not_written",
                ..problem.into()
            })?;
            if work.is_checked {
                require_valid(&message)?;
            }
            let written = FlowValue::Text(text);
            out.artifacts.insert(MESSAGE.into(), written.clone());
            Ok(health::done(out, written))
        }
    }
}

pub struct Hl7MessageNodeAdapter;

#[async_trait]
impl NodeAdapter for Hl7MessageNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        health::ports(FlowDataType::Any)
    }

    fn output_port_type_of(&self, node: &FlowNode, port: &str) -> FlowDataType {
        if port != health::DONE {
            return self.output_port_type(port);
        }
        match Work::of(&node.config).map(|work| work.task) {
            Ok(Task::Split) => FlowDataType::Json,
            Ok(Task::Read {
                pass: Pass::Fields, ..
            }) => FlowDataType::Json,
            Ok(_) => FlowDataType::Text,
            Err(_) => FlowDataType::Any,
        }
    }

    fn produced_artifacts(&self) -> &[(&'static str, FlowDataType)] {
        &[(MESSAGE, FlowDataType::Text)]
    }

    fn active_output_ports(&self, _node: &FlowNode, out: &FlowEnvelope) -> Option<HashSet<String>> {
        Some(health::active_ports(out))
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("hl7_message node requires exactly 1 input edge"))?;
        let work = Work::of(&node.config).map_err(|error| {
            let reason = format!("{NODE_TYPE}.settings []: {error}");
            SafeFailure::new(reason.clone(), reason)
        })?;
        run(&work, &input.envelope, ctx)
            .await
            .map_err(|refusal| refusal.into_failure(NODE_TYPE, &input.envelope))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::node_adapter::PortFailure;
    use std::sync::Arc;

    /// A result of a laboratory, made up.
    const RESULT: &str = concat!(
        "MSH|^~\\&|LAB|SZPITAL|REJESTR|CMC|20261223101500+0100||ORU^R01^ORU_R01|LAB-1|P|2.5.1||||||UNICODE UTF-8\r",
        "PID|1||104882^^^SZPITAL^MR~44051401359^^^PESEL^NI||Testowa^Anna||19800314|F\r",
        "OBR|1||Z-7|GLU^Glukoza^L\r",
        "OBX|1|NM|GLU^Glukoza^L||92.5|mg/dl|70-99|N|||F\r",
        "OBX|2|TX|OPIS^Opis^L||Wynik \\T\\ opis||||||F\r",
    );

    async fn ran(config: Value, input: FlowEnvelope) -> Result<FlowEnvelope> {
        let node = FlowNode {
            id: "h1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        };
        let input = NodeInput {
            from_node_id: "t1".into(),
            from_port: "text".into(),
            envelope: Arc::new(input),
        };
        Hl7MessageNodeAdapter
            .execute(&node, &[input], &stub_ctx())
            .await
    }

    fn text(text: &str) -> FlowEnvelope {
        FlowEnvelope::with_payload(FlowValue::Text(text.into()))
    }

    fn document(value: Value) -> FlowEnvelope {
        FlowEnvelope::with_payload(FlowValue::Json(value))
    }

    fn reading() -> Value {
        json!({
            "fields": [
                { "name": "zdarzenie", "place": "MSH-9.2" },
                { "name": "nazwisko", "place": "PID-5.1" },
                { "name": "numery", "place": "PID-3[*].1" },
                { "name": "drugie_imie", "place": "PID-5.3" },
            ],
            "lists": [{ "name": "wyniki", "segment": "obx", "fields": [
                { "name": "kod", "place": "OBX-3.1" },
                { "name": "wartosc", "place": "OBX-5" },
                { "name": "jednostka", "place": "OBX-6.1" },
            ] }],
        })
    }

    #[tokio::test]
    async fn fields_get_their_names_and_repeated_segments_a_list() {
        let out = ran(reading(), text(RESULT)).await.unwrap();
        let read = json!({
            "zdarzenie": "R01",
            "nazwisko": "Testowa",
            "numery": ["104882", "44051401359"],
            "drugie_imie": null,
            "wyniki": [
                { "kod": "GLU", "wartosc": "92.5", "jednostka": "mg/dl" },
                { "kod": "OPIS", "wartosc": "Wynik & opis", "jednostka": null },
            ],
        });
        assert_eq!(out.payload, FlowValue::Json(read));

        // The same, but the message goes on and a condition reads the variables.
        let mut config = reading();
        config["pass"] = json!("message");
        let out = ran(config, text(RESULT)).await.unwrap();
        assert_eq!(out.payload.as_text(), Some(RESULT));
        assert_eq!(out.variables["zdarzenie"], FlowValue::Text("R01".into()));
        assert_eq!(out.variables["drugie_imie"], FlowValue::Json(Value::Null));
    }

    #[tokio::test]
    async fn a_message_read_before_is_changed_with_the_values_of_the_flow() {
        let mut read = ran(reading(), text(RESULT)).await.unwrap();
        read.payload = FlowValue::Json(json!({
            "nazwisko": "Nowak|Test",
            "badania": [{ "kod": "K", "wynik": 4.1 }, { "kod": "NA", "wynik": 139 }],
        }));
        let config = json!({
            "action": "change",
            "remove": ["OBX"],
            "set": [
                { "place": "PID-5.1", "value": "payload.nazwisko" },
                { "place": "MSH-5", "value": "'ARCHIWUM'" },
            ],
            "add": [{ "segment": "OBX", "from": "payload.badania", "set": [
                { "place": "OBX-2", "value": "'NM'" },
                { "place": "OBX-3.1", "value": "item.kod" },
                { "place": "OBX-5", "value": "item.wynik" },
                { "place": "OBX-11", "value": "'F'" },
            ] }],
            "check": true,
        });
        let out = ran(config, read).await.unwrap();
        let kept = &RESULT[..RESULT.find("OBX").unwrap()];
        let expected = kept
            .replace("Testowa^Anna", "Nowak\\F\\Test^Anna")
            .replace("|REJESTR|", "|ARCHIWUM|")
            + "OBX|1|NM|K||4.1||||||F\rOBX|2|NM|NA||139||||||F\r";
        assert_eq!(out.payload.as_text(), Some(expected.as_str()));
    }

    #[tokio::test]
    async fn a_new_message_has_its_header_and_is_checked() {
        let mut config = json!({
            "action": "create",
            "version": "2.6",
            "kind": "ADT^A08",
            "set": [
                { "place": "EVN-2", "value": "payload.kiedy" },
                { "place": "PID-3", "value": "{'1': payload.numer, '5': 'MR'}" },
                { "place": "PID-5", "value": "{'1': payload.nazwisko, '2': 'Anna'}" },
                { "place": "PV1-2", "value": "'O'" },
            ],
        });
        let patient = json!({ "kiedy": "20261224", "numer": 104882, "nazwisko": "Żak" });
        let out = ran(config.clone(), document(patient.clone()))
            .await
            .unwrap();
        let made = Message::read_text(out.payload.as_text().unwrap()).unwrap();
        for (place, value) in [
            ("MSH-9.1", "ADT"),
            ("MSH-9.2", "A08"),
            ("MSH-9.3", "ADT_A01"),
            ("MSH-12", "2.6"),
            ("PID-3", "104882"),
            ("PID-3.5", "MR"),
            ("PID-5.1", "Żak"),
        ] {
            assert_eq!(made.text(place), value, "{place}");
        }
        assert_eq!(made.text("MSH-10").len(), ID_CHARS);

        // Without the patient's number the message would be sent back by its receiver.
        config["set"].as_array_mut().unwrap().remove(1);
        let refused = refusal(ran(config, document(patient)).await);
        let problems = json!([{ "place": "PID-3", "rule": "value_missing" }]);
        assert_eq!(refused["error"], "not_valid");
        assert_eq!(refused["problems"], problems);
    }

    /// What the `error` port gives.
    fn refusal(result: Result<FlowEnvelope>) -> Value {
        let failure = result.unwrap_err().downcast::<PortFailure>().unwrap();
        let reason = failure.failure.reason();
        assert!(!reason.contains("tajne"), "{reason}");
        assert_eq!(
            Hl7MessageNodeAdapter.active_output_ports(&node(), &failure.envelope),
            Some(HashSet::from(["error".to_string()]))
        );
        match failure.envelope.payload {
            FlowValue::Json(payload) => {
                let code = payload["error"].as_str().unwrap();
                assert!(
                    reason.starts_with(&format!("{NODE_TYPE}.{code} [")),
                    "{reason}"
                );
                payload
            }
            other => panic!("{other:?}"),
        }
    }

    fn node() -> FlowNode {
        FlowNode {
            id: "h1".into(),
            node_type: NODE_TYPE.into(),
            config: json!({}),
            position: None,
            label: None,
            region: None,
        }
    }

    #[tokio::test]
    async fn what_a_message_makes_impossible_goes_out_by_the_error_port_without_a_value() {
        let several = format!("{RESULT}{RESULT}");
        let set = |place: &str, value: &str| json!({ "action": "change", "set": [{ "place": place, "value": value }] });
        let checked = json!({ "check": true });
        let latin = RESULT.replace("UNICODE UTF-8", "8859/2");
        for (config, input, code, place) in [
            (reading(), text("tajne"), "unreadable", json!("")),
            (
                reading(),
                text("MSH|^~\\&|A\rtajne\r"),
                "unreadable",
                json!("#2"),
            ),
            (
                reading(),
                document(json!({ "a": "tajne" })),
                "no_message",
                Value::Null,
            ),
            (reading(), text(&several), "several", Value::Null),
            (
                checked,
                text(&RESULT.replace("92.5", "tajne")),
                "not_valid",
                json!("OBX-5"),
            ),
            (
                set("PID-5.1", "payload.nazwisko"),
                text(RESULT),
                "value",
                json!("PID-5.1"),
            ),
            (
                json!({ "action": "change", "add": [
                    { "segment": "NTE", "from": "'tajne'", "set": [{ "place": "NTE-3", "value": "'x'" }] },
                ] }),
                text(RESULT),
                "no_list",
                json!("NTE"),
            ),
            (
                set("OBX[9]-5", "'x'"),
                text(RESULT),
                "not_written",
                json!("OBX[9]-5"),
            ),
            (
                set("PID-5.1", "'Анна'"),
                text(&latin),
                "not_written",
                json!("MSH-18"),
            ),
        ] {
            let refused = refusal(ran(config.clone(), input).await);
            assert_eq!(refused["error"], code, "{config}");
            assert_eq!(refused["problems"][0]["place"], place, "{config}");
        }
    }

    #[tokio::test]
    async fn a_file_is_split_into_its_messages() {
        let file = format!("FHS|^~\\&|LAB\rBHS|^~\\&|LAB\r{RESULT}{RESULT}BTS|2\rFTS|1\r");
        let out = ran(json!({ "action": "split" }), text(&file))
            .await
            .unwrap();
        assert_eq!(out.payload, FlowValue::Json(json!([RESULT, RESULT])));
        // One of them comes from a loop over the list as JSON.
        let out = ran(reading(), document(json!(RESULT))).await.unwrap();
        assert_eq!(out.artifacts[MESSAGE].as_text(), Some(RESULT));
    }

    #[test]
    fn settings_that_could_never_work_are_refused_with_the_part_they_are_about() {
        let list = |fields: Value| json!({ "lists": [{ "name": "w", "segment": "OBX", "fields": fields }] });
        let field = |name: &str, place: &str| json!({ "name": name, "place": place });
        let create = |more: Value| {
            let mut config = json!({ "action": "create", "kind": "ADT^A01" });
            config
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            config
        };
        let set = |place: &str, value: &str| json!({ "set": [{ "place": place, "value": value }] });
        for (config, code, name) in [
            (json!({}), "nothing", ""),
            (json!({ "action": "guess" }), "value", ""),
            (json!({ "fields": [field("a", "PID5")] }), "place", "PID5"),
            (
                json!({ "fields": [field(" ", "PID-5")] }),
                "name_empty",
                "PID-5",
            ),
            (
                json!({ "fields": [field("a", "PID-5"), field("a", "PID-6")] }),
                "name_taken",
                "a",
            ),
            (json!({ "fields": [field("", "")] }), "place_empty", ""),
            (list(json!([])), "list_empty", "OBX"),
            (list(json!([field("a", "OBR-3")])), "place", "OBR-3"),
            (list(json!([field("a", "OBX[2]-3")])), "place", "OBX[2]-3"),
            (create(json!({ "version": "2.9" })), "version", ""),
            (create(json!({ "kind": "ADT^Z99" })), "kind", "ADT^Z99"),
            (create(json!({ "remove": ["P"] })), "segment", "P"),
            (create(set("MSH-2", "'x'")), "place", "MSH-2"),
            (create(set("PID-3[*]", "'x'")), "place", "PID-3[*]"),
            (create(set("PID-3", " ")), "value_empty", "PID-3"),
            (create(set("PID-3", "payload.(")), "expression", "PID-3"),
            (
                create(json!({ "add": [{ "segment": "OBX", "from": "payload.w" }] })),
                "list_empty",
                "OBX",
            ),
            (create(json!({ "kind": " " })), "kind_empty", ""),
        ] {
            let refused = check_settings(&config).unwrap_err();
            assert_eq!(
                (refused.code, refused.name.as_str()),
                (code, name),
                "{config}"
            );
        }
        assert_eq!(check_settings(&reading()), Ok(()));
        assert_eq!(check_settings(&json!({ "check": true })), Ok(()));
        assert_eq!(check_settings(&json!({ "action": "split" })), Ok(()));
    }

    #[test]
    fn the_editor_and_the_save_see_what_the_block_gives_and_reads() {
        let gives = |config: Value| {
            let node = FlowNode { config, ..node() };
            Hl7MessageNodeAdapter.output_port_type_of(&node, "full")
        };
        assert_eq!(gives(reading()), FlowDataType::Json);
        assert_eq!(
            gives(json!({ "pass": "message", "check": true })),
            FlowDataType::Text
        );
        assert_eq!(gives(json!({ "action": "change" })), FlowDataType::Text);
        let mut config = json!({
            "action": "change",
            "set": [{ "place": "PID-5.1", "value": "payload.a" }],
            "add": [{ "segment": "OBX", "from": "payload.b", "set": [{ "place": "OBX-5", "value": "item.c" }] }],
        });
        assert_eq!(
            expressions(&config),
            [
                ("PID-5.1".to_string(), "payload.a", &[] as &[&str]),
                ("OBX".to_string(), "payload.b", &[]),
                ("OBX-5".to_string(), "item.c", &["item"]),
            ]
        );
        config["action"] = json!("read");
        assert_eq!(expressions(&config), []);
    }
}
