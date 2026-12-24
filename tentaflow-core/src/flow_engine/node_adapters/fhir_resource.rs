// ===== File: flow_engine/node_adapters/fhir_resource.rs - block "fhir_resource": checks, writes anew, reads and makes FHIR R4 resources =====
//
// A resource travels between blocks as text, JSON or XML. A document that does not read
// whole is not written in the other form: what the standard does not know would be lost
// on the way.
//
// What nobody could check, such as a code of a dictionary that is not loaded, is not
// "right": the block leaves a report with the run that names it. Neither is a resource
// whose checking did not end in time. Neither the report nor a failure holds a value of
// the resource, only places and rules.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tentaflow_health::fhir::{self, Codes, Draft, Expression, Form, Level, Problem, Reading};

use super::health::{self, Refusal};
use super::settings::{require, SettingsError};
use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, validate_syntax, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::places::{self, Grant, Place};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub const NODE_TYPE: &str = "fhir_resource";
/// Under which the resource stays with the run.
const RESOURCE: &str = "fhir_resource";
/// Under which the run keeps what was found wrong and what nobody could check.
const REPORT: &str = "fhir_report";
/// A dictionary read from a file is read again after this long.
const DICTIONARY_KEPT: Duration = Duration::from_secs(600);
const MOST_KEPT: usize = 4;
/// How long one resource may be checked. The slowest published example takes a fraction
/// of it; a document made to keep the checking busy is refused, never "valid".
const CHECK_TIME: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Check,
    /// JSON into XML or the other way.
    Convert,
    Read,
    Create,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Out {
    /// The form the resource came in.
    Same,
    Json,
    Xml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Pass {
    Fields,
    /// The resource goes on, the fields are variables of the flow.
    Resource,
}

/// A name in the flow for what an expression of FHIRPath finds.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Field {
    name: String,
    expression: String,
}

/// A place of the resource and the expression of the flow that gives its value.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Entry {
    place: String,
    value: String,
}

/// A file with a dictionary of codes, in a folder or a bucket the block names. A bucket is
/// read as the person who chose it, whom only the save of the flow writes in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
struct Dictionary {
    place: Place,
    #[serde(default)]
    name: String,
    #[serde(default)]
    granted_by: Option<String>,
}

fn grant_of<'a>(
    db: Option<&'a crate::db::DbPool>,
    cipher: Option<&'a Arc<crate::crypto::SettingsCipher>>,
    dictionary: &'a Dictionary,
    flow: &'a str,
) -> Option<Grant<'a>> {
    Some(Grant {
        db: db?,
        by: dictionary.granted_by.as_deref()?,
        flow,
        cipher,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct Settings {
    action: Action,
    form: Out,
    /// Absent it is on for a resource made here and for a check.
    check: Option<bool>,
    fields: Vec<Field>,
    pass: Pass,
    kind: String,
    set: Vec<Entry>,
    dictionaries: Vec<Dictionary>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            action: Action::Check,
            form: Out::Same,
            check: None,
            fields: Vec::new(),
            pass: Pass::Fields,
            kind: String::new(),
            set: Vec::new(),
            dictionaries: Vec::new(),
        }
    }
}

/// The settings with every expression read, so what passes here fails only on a resource.
#[derive(Debug)]
struct Work {
    form: Out,
    is_checked: bool,
    check_time: Duration,
    dictionaries: Vec<Dictionary>,
    task: Task,
}

#[derive(Debug)]
enum Task {
    Check,
    Convert,
    Read {
        fields: Vec<(String, Expression)>,
        pass: Pass,
    },
    Create {
        kind: String,
        set: Vec<(String, String)>,
    },
}

/// Refuses at save what no resource could make work.
pub fn check_settings(config: &Value) -> Result<(), SettingsError> {
    Work::of(config).map(|_| ())
}

/// The expressions of the flow the block works out, with their places.
pub fn expressions(config: &Value) -> Vec<(String, &str, &'static [&'static str])> {
    if config["action"].as_str() != Some("create") {
        return Vec::new();
    }
    let entries = config["set"].as_array().into_iter().flatten();
    entries
        .filter_map(|entry| {
            let place = entry["place"].as_str().unwrap_or_default();
            Some((place.to_string(), entry["value"].as_str()?, &[] as &[&str]))
        })
        .collect()
}

impl Work {
    fn of(config: &Value) -> Result<Self, SettingsError> {
        let settings: Settings = serde_json::from_value(config.clone()).map_err(|e| {
            SettingsError::new("value", format!("a setting has a wrong value: {e}"))
        })?;
        let is_checked = settings
            .check
            .unwrap_or(matches!(settings.action, Action::Check | Action::Create));
        for dictionary in &settings.dictionaries {
            places::check(&dictionary.place)
                .map_err(|(code, says)| SettingsError::new(code, says))?;
            require(
                !dictionary.name.trim().is_empty(),
                "dictionary_empty",
                "write the name of every file with a dictionary",
            )?;
        }
        let task = match settings.action {
            Action::Check => Task::Check,
            Action::Convert => {
                require(
                    settings.form != Out::Same,
                    "form",
                    "choose the form to write the resource in",
                )?;
                Task::Convert
            }
            Action::Read => settings.reading()?,
            Action::Create => settings.making()?,
        };
        Ok(Self {
            form: settings.form,
            is_checked,
            check_time: CHECK_TIME,
            dictionaries: settings.dictionaries,
            task,
        })
    }
}

impl Settings {
    fn reading(&self) -> Result<Task, SettingsError> {
        require(
            !self.fields.is_empty(),
            "nothing",
            "choose what to read from the resource",
        )?;
        let mut taken = BTreeSet::new();
        let mut fields = Vec::new();
        for Field { name, expression } in &self.fields {
            let name = name.trim();
            if name.is_empty() {
                let says = format!("{expression} has no name in the flow");
                return Err(SettingsError::about(expression, "name_empty", says));
            }
            if !taken.insert(name) {
                let says = format!("two fields have the name \"{name}\"");
                return Err(SettingsError::about(name, "name_taken", says));
            }
            let read = Expression::read(expression.trim())
                .map_err(|e| SettingsError::about(name, "path", format!("{name}: {e}")))?;
            fields.push((name.to_string(), read));
        }
        Ok(Task::Read {
            fields,
            pass: self.pass,
        })
    }

    fn making(&self) -> Result<Task, SettingsError> {
        let kind = self.kind.trim();
        require(
            !kind.is_empty(),
            "kind_empty",
            "choose the kind of the resource",
        )?;
        let mut draft = Draft::of(kind).ok_or_else(|| {
            SettingsError::about(kind, "kind", format!("FHIR R4 has no resource \"{kind}\""))
        })?;
        let mut set = Vec::new();
        for Entry { place, value } in &self.set {
            let place = place.trim();
            require(
                !place.is_empty(),
                "place_empty",
                "a row has no place in the resource",
            )?;
            // A place the resource does not have is refused now, not on the first message.
            draft
                .put(place, &Value::Null)
                .map_err(|problem| SettingsError::about(place, "place", problem.to_string()))?;
            if value.trim().is_empty() {
                let says = format!("{place} has no value");
                return Err(SettingsError::about(place, "value_empty", says));
            }
            validate_syntax(value, None)
                .map_err(|e| SettingsError::about(place, "expression", format!("{place}: {e}")))?;
            set.push((place.to_string(), value.clone()));
        }
        Ok(Task::Create {
            kind: kind.to_string(),
            set,
        })
    }
}

fn listed(problems: &[Problem]) -> Vec<Value> {
    problems
        .iter()
        .map(|problem| {
            json!({
                "place": problem.place,
                "rule": problem.rule,
                "level": problem.rule.level(),
                "about": problem.about,
            })
        })
        .collect()
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self {
            problems: listed(std::slice::from_ref(&problem)),
            ..Self::new("unreadable", problem.to_string())
        }
    }
}

/// The text of the resource the block works on: what came in, a file with it, or the
/// resource an earlier block left when only its fields came here.
async fn document(input: &FlowEnvelope, ctx: &ExecutionContext) -> Result<Vec<u8>, Refusal> {
    let begins_like_one = |text: &str| {
        let text = text.trim_start_matches('\u{feff}').trim_start();
        text.starts_with('{') || text.starts_with('<')
    };
    let left = input.artifacts.get(RESOURCE).and_then(FlowValue::as_text);
    match &input.payload {
        FlowValue::Text(text) | FlowValue::Json(Value::String(text)) if begins_like_one(text) => {
            Ok(text.clone().into_bytes())
        }
        FlowValue::Json(value @ Value::Object(object)) if object.contains_key("resourceType") => {
            Ok(value.to_string().into_bytes())
        }
        FlowValue::Other { blob_ref, .. } => ctx
            .blobs
            .get(blob_ref)
            .await
            .map_err(|_| Refusal::new("no_resource", "the file could not be read")),
        _ => match left {
            Some(left) => Ok(left.as_bytes().to_vec()),
            None => Err(Refusal::new(
                "no_resource",
                "what came to the block is no FHIR resource, and no block before it had one",
            )),
        },
    }
}

/// The dictionaries the author chose, read once and kept for a while. Whether the person
/// who chose a bucket may still read it is asked on every run, also of a kept one.
async fn dictionaries(chosen: &[Dictionary], flow: &str) -> Result<Arc<Codes>, Refusal> {
    static KEPT: LazyLock<Mutex<HashMap<Vec<Dictionary>, (Instant, Arc<Codes>)>>> =
        LazyLock::new(Default::default);
    if chosen.is_empty() {
        return Ok(Arc::new(Codes::default()));
    }
    let db = crate::db::global_pool();
    let cipher = crate::addon::native_apps::global_settings_cipher();
    let mut key = chosen.to_vec();
    key.sort();
    let unread = |at: usize, says: &str| Refusal {
        problems: vec![json!({ "place": format!("dictionaries[{at}]") })],
        ..Refusal::new(
            "dictionary",
            format!("a dictionary could not be read: {says}"),
        )
    };
    let kept = KEPT
        .lock()
        .get(&key)
        .filter(|(at, _)| at.elapsed() < DICTIONARY_KEPT)
        .map(|(_, codes)| codes.clone());
    if let Some(codes) = kept {
        for (at, dictionary) in key.iter().enumerate() {
            let grant = grant_of(db.as_ref(), cipher.as_ref(), dictionary, flow);
            places::still_allowed(&dictionary.place, &dictionary.name, false, grant)
                .await
                .map_err(|e| unread(at, &e.to_string()))?;
        }
        return Ok(codes);
    }
    let mut codes = Codes::default();
    for (at, dictionary) in key.iter().enumerate() {
        let unread = |says: &str| unread(at, says);
        let bytes = places::read(
            &dictionary.place,
            &dictionary.name,
            places::LARGEST_DICTIONARY,
            grant_of(db.as_ref(), cipher.as_ref(), dictionary, flow),
        )
        .await
        .map_err(|e| unread(&e.to_string()))?;
        let text = String::from_utf8(bytes).map_err(|_| unread("the file is not text"))?;
        codes.load(&text).map_err(|e| unread(&e.to_string()))?;
    }
    let codes = Arc::new(codes);
    let mut kept = KEPT.lock();
    if kept.len() >= MOST_KEPT {
        kept.clear();
    }
    kept.insert(key, (Instant::now(), codes.clone()));
    Ok(codes)
}

/// Refuses a resource with a broken rule, and one whose checking did not end in time;
/// gives what was only advice and what nobody could check. The checking can take seconds,
/// so it runs where it keeps no other block waiting.
async fn require_valid(
    reading: Arc<Reading>,
    codes: Arc<Codes>,
    time: Duration,
) -> Result<Value, Refusal> {
    let unfinished = |says: String| {
        let sentence = format!("{says}; it is not known whether the resource is valid");
        Refusal::new("unfinished", sentence)
    };
    let problems = tokio::task::spawn_blocking(move || reading.check_within(&codes, time))
        .await
        .map_err(|_| unfinished("the checking of the resource stopped".into()))?
        .map_err(|late| unfinished(late.to_string()))?;
    let errors: Vec<Problem> = problems
        .iter()
        .filter(|problem| problem.rule.level() == Level::Error)
        .cloned()
        .collect();
    if !errors.is_empty() {
        return Err(Refusal {
            problems: listed(&errors),
            ..Refusal::new("not_valid", "the resource breaks the rules of FHIR R4")
        });
    }
    let of = |level: Level| -> Vec<Problem> {
        problems
            .iter()
            .filter(|problem| problem.rule.level() == level)
            .cloned()
            .collect()
    };
    Ok(json!({
        "valid": true,
        "warnings": listed(&of(Level::Warning)),
        "not_checked": listed(&of(Level::NotChecked)),
    }))
}

/// A document written anew keeps all only when it was read without a problem.
fn require_whole(reading: &Reading) -> Result<(), Refusal> {
    if reading.problems.is_empty() {
        return Ok(());
    }
    Err(Refusal {
        problems: listed(&reading.problems),
        ..Refusal::new(
            "not_whole",
            "parts of the resource do not fit FHIR R4; written anew they would be lost",
        )
    })
}

/// The resource as it goes on: the text that came when its form stays, else written anew.
fn passed(reading: &Reading, form: Out, came: Option<String>) -> Result<String, Refusal> {
    let as_xml = match form {
        Out::Same => reading.form == Form::Xml,
        Out::Json => false,
        Out::Xml => true,
    };
    match came {
        Some(text) if as_xml == (reading.form == Form::Xml) => Ok(text),
        _ => {
            require_whole(reading)?;
            Ok(if as_xml {
                reading.root.to_xml()
            } else {
                reading.root.to_json()
            })
        }
    }
}

/// One value is a value, several a list, none nothing.
fn one_or_list(mut values: Vec<Value>) -> Value {
    match values.len() {
        0 => Value::Null,
        1 => values.pop().unwrap_or_default(),
        _ => values.into(),
    }
}

async fn run(
    work: &Work,
    input: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope, Refusal> {
    let codes = dictionaries(&work.dictionaries, &ctx.flow_id).await?;
    let mut out = input.clone();
    let (reading, came) = match &work.task {
        Task::Create { kind, set } => {
            let scope = ExprScope {
                vars: &input.variables,
                payload: &input.payload,
                artifacts: &input.artifacts,
                meta: &input.meta,
                extras: &[],
            };
            let mut draft =
                Draft::of(kind).ok_or_else(|| Refusal::new("kind", "no such resource"))?;
            for (place, expression) in set {
                // What went wrong may quote the message, so only the place is named.
                let value = evaluate(expression, &scope, None).map_err(|_| Refusal {
                    problems: vec![json!({ "place": place })],
                    ..Refusal::new(
                        "value",
                        format!("the value for {place} could not be worked out"),
                    )
                })?;
                draft.put(place, &value).map_err(|problem| Refusal {
                    code: "not_written",
                    ..problem.into()
                })?;
            }
            (draft.done(), None)
        }
        _ => {
            let document = document(input, ctx).await?;
            (fhir::read(&document)?, String::from_utf8(document).ok())
        }
    };
    let reading = Arc::new(reading);
    let report = if work.is_checked {
        require_valid(reading.clone(), codes, work.check_time).await?
    } else {
        json!({ "valid": Value::Null, "warnings": [], "not_checked": [] })
    };
    out.artifacts.insert(REPORT.into(), FlowValue::Json(report));
    let resource = FlowValue::Text(passed(&reading, work.form, came)?);
    out.artifacts.insert(RESOURCE.into(), resource.clone());
    let Task::Read { fields, pass } = &work.task else {
        return Ok(health::done(out, resource));
    };
    let mut read = Map::new();
    for (name, expression) in fields {
        let values = reading.values(expression).map_err(|_| Refusal {
            problems: vec![json!({ "place": name })],
            ..Refusal::new(
                "value",
                format!("{name} could not be read from the resource"),
            )
        })?;
        read.insert(name.clone(), one_or_list(values));
    }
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
    Ok(health::done(out, resource))
}

pub struct FhirResourceNodeAdapter;

#[async_trait]
impl NodeAdapter for FhirResourceNodeAdapter {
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
            Ok(Task::Read {
                pass: Pass::Fields, ..
            }) => FlowDataType::Json,
            Ok(_) => FlowDataType::Text,
            Err(_) => FlowDataType::Any,
        }
    }

    fn produced_artifacts(&self) -> &[(&'static str, FlowDataType)] {
        &[(RESOURCE, FlowDataType::Text), (REPORT, FlowDataType::Json)]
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
            .ok_or_else(|| anyhow!("fhir_resource node requires exactly 1 input edge"))?;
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

    /// A patient, made up, in XML with a number that keeps its zeros.
    const PATIENT: &str = r#"<Patient xmlns="http://hl7.org/fhir"><id value="p1"/><name><family value="Testowa"/><given value="Anna"/></name><gender value="female"/><birthDate value="1980-03-14"/><multipleBirthInteger value="2"/></Patient>"#;

    async fn ran(config: Value, payload: FlowValue) -> Result<FlowEnvelope> {
        let node = FlowNode {
            id: "f1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        };
        let input = NodeInput {
            from_node_id: "t1".into(),
            from_port: "text".into(),
            envelope: Arc::new(FlowEnvelope::with_payload(payload)),
        };
        FhirResourceNodeAdapter
            .execute(&node, &[input], &stub_ctx())
            .await
    }

    fn refusal(error: anyhow::Error) -> Value {
        let failure = error.downcast::<PortFailure>().unwrap();
        assert_eq!(failure.port, "error");
        match &failure.envelope.payload {
            FlowValue::Json(value) => value.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_resource_is_checked_written_anew_read_and_made() {
        let out = ran(
            json!({ "action": "convert", "form": "json" }),
            FlowValue::Text(PATIENT.into()),
        )
        .await
        .unwrap();
        let FlowValue::Text(written) = &out.payload else {
            panic!()
        };
        let back: Value = serde_json::from_str(written).unwrap();
        assert_eq!(back["name"][0]["family"], "Testowa");
        assert_eq!(back["multipleBirthInteger"], 2);

        let read = json!({ "action": "read", "fields": [
            { "name": "nazwisko", "expression": "name.family" },
            { "name": "imiona", "expression": "name.given" },
            { "name": "telefon", "expression": "telecom.value" },
        ] });
        let out = ran(read, FlowValue::Text(written.clone())).await.unwrap();
        assert_eq!(
            out.payload,
            FlowValue::Json(json!({ "nazwisko": "Testowa", "imiona": "Anna", "telefon": null }))
        );

        let make = json!({ "action": "create", "kind": "Observation", "form": "json", "set": [
            { "place": "status", "value": "'final'" },
            { "place": "code.text", "value": "payload.badanie" },
            { "place": "valueQuantity.value", "value": "payload.wynik" },
        ] });
        let out = ran(
            make,
            FlowValue::Json(json!({ "badanie": "Glukoza", "wynik": 92.5 })),
        )
        .await
        .unwrap();
        let FlowValue::Text(made) = &out.payload else {
            panic!()
        };
        assert!(made.contains("\"value\":92.5"), "{made}");
        let Some(FlowValue::Json(report)) = out.artifacts.get(REPORT) else {
            panic!()
        };
        assert_eq!(report["valid"], true);
    }

    /// A broken rule names its place and rule; the value stays out of the failure.
    #[tokio::test]
    async fn a_broken_resource_leaves_by_the_error_port_without_its_values() {
        let broken = PATIENT.replace("female", "Kowalska-Tajna");
        let error = ran(json!({ "action": "check" }), FlowValue::Text(broken))
            .await
            .unwrap_err();
        let failure = error.to_string();
        assert!(!failure.contains("Kowalska-Tajna"), "{failure}");
        let said = refusal(error);
        assert_eq!(said["error"], "not_valid");
        assert_eq!(said["problems"][0]["place"], "Patient.gender");
        assert!(!said.to_string().contains("Kowalska-Tajna"));

        let unknown = PATIENT.replace("<gender", "<plec value=\"Tajna\"/><gender");
        let error = ran(
            json!({ "action": "convert", "form": "json", "check": false }),
            FlowValue::Text(unknown),
        )
        .await
        .unwrap_err();
        assert_eq!(refusal(error)["error"], "not_whole");
    }

    /// A resource whose checking did not end in time is refused, never passed as valid.
    #[tokio::test]
    async fn a_resource_not_checked_in_time_is_refused() {
        let mut work = Work::of(&json!({ "action": "check" })).unwrap();
        work.check_time = Duration::ZERO;
        let input = FlowEnvelope::with_payload(FlowValue::Text(PATIENT.into()));
        let Err(refused) = run(&work, &input, &stub_ctx()).await else {
            panic!("a check without time passed");
        };
        assert_eq!(refused.code, "unfinished");
        assert!(
            !refused.sentence.contains("Testowa"),
            "{}",
            refused.sentence
        );
    }

    #[test]
    fn settings_that_no_resource_could_use_are_refused() {
        for wrong in [
            json!({ "action": "convert", "form": "same" }),
            json!({ "action": "read", "fields": [] }),
            json!({ "action": "read", "fields": [{ "name": "a", "expression": "name." }] }),
            json!({ "action": "create", "kind": "Pacjent" }),
            json!({ "action": "create", "kind": "Patient", "set": [{ "place": "imie", "value": "'A'" }] }),
            json!({ "action": "create", "kind": "Patient", "set": [{ "place": "gender", "value": "payload.(" }] }),
        ] {
            assert!(check_settings(&wrong).is_err(), "{wrong}");
        }
    }
}
