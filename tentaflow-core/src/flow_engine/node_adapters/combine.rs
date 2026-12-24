// =============================================================================
// Plik: flow_engine/node_adapters/combine.rs
// Opis: CombineNodeAdapter - fan-in node. Konsumuje N incoming edges z
//       roznych branchy flow, czeka az wszystkie wygeneruja envelope, laczy
//       ich tekstowa reprezentacje w jeden output (FlowValue::Text) albo, gdy
//       autor tak wybral (`result: "fields"`), sklada z nich jeden dokument
//       JSON z polem na kazde wejscie. Zwolniony z R4 (1-input-edge)
//       w validation.rs.
//
//       Metadane (session_id w envelope.meta + ctx.session_id, conversation
//       history, system_prompts) bierze z pierwszego inputu - wszystkie
//       branche zaczynaja od tego samego triggera, wiec metadane sa zwykle
//       identyczne. Payload nadpisany na zlepiony tekst, artifacts z
//       pierwszego inputu zachowane. Variables z wszystkich live branchy
//       scalane per-key polityka z configu (§3.12).
// =============================================================================

use std::collections::HashSet;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::variable_merge::{merge_ordered, MergeSource};
use crate::flow_engine::types::{FlowDataType, FlowDefinition, FlowNode};

pub const NODE_TYPE: &str = "combine";

/// Why the inputs cannot become the fields of one document. `input` is the id of
/// the block the input comes from.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FieldsError {
    #[error("unknown result {0} (expected \"text\" or \"fields\")")]
    UnknownResult(String),
    #[error("the input from '{input}' has no field name")]
    NoName { input: String },
    #[error("two inputs have the field name '{name}'")]
    SameName { name: String },
    #[error("a block that starts a loop also takes the state of the last round, which has no field name")]
    StartsLoop,
}

/// Whether the block gives one document with a field for every input.
fn gives_document(config: &Value) -> Result<bool, FieldsError> {
    match config.get("result") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(result)) if result == "text" => Ok(false),
        Some(Value::String(result)) if result == "fields" => Ok(true),
        Some(other) => Err(FieldsError::UnknownResult(other.to_string())),
    }
}

/// The name the author gave the input from `port` of the block `from`. It is kept
/// in `config.fields` as `{from, port, name}`, so a new label of that block does
/// not rename a field other systems already read.
fn field_name<'a>(config: &'a Value, from: &str, port: &str) -> Result<&'a str, FieldsError> {
    config
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|field| field["from"] == from && field["port"] == port)
        .and_then(|field| field["name"].as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| FieldsError::NoName {
            input: from.to_string(),
        })
}

/// Refuses at save the names that would lose an input on a run.
pub fn check_fields(def: &FlowDefinition, node: &FlowNode) -> Result<(), FieldsError> {
    if !gives_document(&node.config)? {
        return Ok(());
    }
    let mut taken = HashSet::new();
    for edge in def.edges.iter().filter(|edge| edge.to == node.id) {
        if edge.is_loop_back() {
            return Err(FieldsError::StartsLoop);
        }
        let name = field_name(&node.config, &edge.from, &edge.from_port)?;
        if !taken.insert(name) {
            return Err(FieldsError::SameName {
                name: name.to_string(),
            });
        }
    }
    Ok(())
}

/// One document with a field for every branch that ran. A skipped branch is not
/// among the inputs, and one that handed on nothing gets no field either, so
/// `has(payload.field)` tells whether there is a value.
fn document(config: &Value, inputs: &[&NodeInput]) -> Result<Value> {
    let mut fields = serde_json::Map::new();
    for input in inputs {
        let name = field_name(config, &input.from_node_id, &input.from_port)?;
        let value = match readable(&input.envelope) {
            FlowValue::Empty => continue,
            FlowValue::Text(text) => Value::String(text.clone()),
            FlowValue::Json(json) => json.clone(),
            FlowValue::Embedding(numbers) => serde_json::json!(numbers),
            FlowValue::Audio { .. }
            | FlowValue::Image { .. }
            | FlowValue::Video { .. }
            | FlowValue::Other { .. } => bail!(
                "combine.file_input {}: one document takes text and JSON, this input is a file",
                Value::from(name)
            ),
        };
        if fields.insert(name.to_string(), value).is_some() {
            return Err(FieldsError::SameName {
                name: name.to_string(),
            }
            .into());
        }
    }
    Ok(Value::Object(fields))
}

pub struct CombineNodeAdapter;

impl CombineNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CombineNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// Domyslny separator miedzy textami z poszczegolnych branchy. Operator
/// moze nadpisac w `node.config["separator"]`.
const DEFAULT_SEPARATOR: &str = "\n\n";

#[async_trait]
impl NodeAdapter for CombineNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        // Combine akceptuje wszystko (text, json, audio z pre-text bridge,
        // image z OCR itd.) - kazdy input mapowany na text representation
        // przez `flow_value_to_text`.
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Text)]
    }

    fn output_port_type_of(&self, node: &FlowNode, port: &str) -> FlowDataType {
        match gives_document(&node.config) {
            Ok(true) => FlowDataType::Json,
            _ => self.output_port_type(port),
        }
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        if inputs.is_empty() {
            return Err(anyhow!(
                "combine node '{}' has no incoming edges (need >=1)",
                node.id
            ));
        }

        // Deterministyczna kolejnosc: po `from_node_id`, zeby ten sam zestaw
        // branchy zawsze laczyl sie tak samo. Inputs nie sa gwarantowanie
        // posortowane przez executor.
        let mut sorted: Vec<&NodeInput> = inputs.iter().collect();
        sorted.sort_by(|a, b| a.from_node_id.cmp(&b.from_node_id));

        let payload = if gives_document(&node.config)? {
            FlowValue::Json(document(&node.config, &sorted)?)
        } else {
            FlowValue::Text(joined_text(&node.config, &sorted))
        };

        // Bierzemy envelope z pierwszego (po sortowaniu) brancha jako baze -
        // niesie session_id w meta, conversation context, artifacts. Pozostali
        // branche maja zwykle te same metadane (wspolny trigger), wiec ich
        // meta nie laczymy zeby uniknac konfliktu duplikatow.
        let mut out = (*sorted[0].envelope).clone();
        out.payload = payload;
        // Variables z wszystkich live branchy scalane per-key polityka (§3.12).
        // Skipped poprzednicy nie maja outputu, wiec build_inputs ich pomija -
        // tu sa tylko zywe wejscia. Bez wejsc lub w liniowym flow (1 wejscie)
        // to passthrough variables pierwszego brancha. Deterministyczna
        // kolejnosc po from_node_id zachowana przez `sorted`.
        let sources: Vec<MergeSource<'_>> = sorted
            .iter()
            .map(|inp| MergeSource {
                port: Some(inp.from_port.as_str()),
                variables: &inp.envelope.variables,
            })
            .collect();
        out.variables = merge_ordered(node, &format!("combine node '{}'", node.id), &sources)?;
        Ok(out)
    }
}

fn joined_text(config: &Value, inputs: &[&NodeInput]) -> String {
    let separator = config
        .get("separator")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_SEPARATOR);
    // Puste czlony odfiltrowane - inaczej audio (renderowane do "") albo
    // Empty payload zostawialy wiszace separatory w prompcie LLM.
    // A meeting's trigger carries history, while STT carries the current
    // request. Keep the metadata and variable merge order independent of
    // presentation: the STT branch also owns the raw transcript.
    let current = |input: &NodeInput| {
        let meta = &input.envelope.meta;
        meta.contains_key("meeting_id") && meta.contains_key("stt_transcript")
    };
    let parts: Vec<String> = inputs
        .iter()
        .filter(|input| !current(input))
        .chain(inputs.iter().filter(|input| current(input)))
        .map(|input| flow_value_to_text(readable(&input.envelope)))
        .filter(|s| !s.is_empty())
        .collect();
    parts.join(separator)
}

/// What one incoming envelope has to say. A textual payload wins; otherwise the
/// text travels in the trigger's multimodal seed artifacts (`input_{n}`, e.g.
/// payload=Audio with the typed message in `input_0`), so the first textual one
/// in key order is used - without it the message would vanish because Audio
/// renders to "". The payload itself stays the last resort.
fn readable(env: &FlowEnvelope) -> &FlowValue {
    if is_textual(&env.payload) {
        return &env.payload;
    }
    let mut keys: Vec<&String> = env
        .artifacts
        .iter()
        .filter(|(k, v)| k.starts_with("input_") && is_textual(v))
        .map(|(k, _)| k)
        .collect();
    keys.sort();
    match keys.first() {
        Some(k) => &env.artifacts[*k],
        None => &env.payload,
    }
}

fn is_textual(v: &FlowValue) -> bool {
    matches!(v, FlowValue::Text(_) | FlowValue::Json(_))
}

/// Mapuje dowolny `FlowValue` na string. Dla typow blob-owych zwraca krotki
/// placeholder z mime, zeby downstream LLM widzial ze byl zalacznik bez
/// inline'owania bytes.
fn flow_value_to_text(v: &FlowValue) -> String {
    match v {
        FlowValue::Empty => String::new(),
        FlowValue::Text(s) => s.clone(),
        FlowValue::Json(j) => j.to_string(),
        // Audio NIE jest inline'owane do tekstu - w pipeline audio→tekst zawsze
        // idzie przez STT, a surowy placeholder "<audio: ...>" w prompcie LLM to
        // smiec (text LLM nic z nim nie zrobi). Zwracamy "" → combine je odfiltruje.
        FlowValue::Audio { .. } => String::new(),
        FlowValue::Image { mime, .. } => format!("<image: {mime}>"),
        FlowValue::Video { mime, .. } => format!("<video: {mime}>"),
        FlowValue::Embedding(values) => format!("<embedding: {} dims>", values.len()),
        FlowValue::Other { mime, filename, .. } => match filename {
            Some(name) => format!("<file: {name} ({mime})>"),
            None => format!("<file: {mime}>"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use serde_json::json;
    use std::sync::Arc;

    fn combine_node(separator: Option<&str>) -> FlowNode {
        let config = match separator {
            Some(s) => serde_json::json!({ "separator": s }),
            None => serde_json::Value::Null,
        };
        FlowNode {
            id: "c1".into(),
            node_type: "combine".into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input_with_vars(
        from_node_id: &str,
        from_port: &str,
        vars: &[(&str, FlowValue)],
    ) -> NodeInput {
        let mut env = FlowEnvelope::with_payload(FlowValue::Text(from_node_id.into()));
        for (k, v) in vars {
            env.variables.insert((*k).to_string(), v.clone());
        }
        NodeInput {
            from_node_id: from_node_id.into(),
            from_port: from_port.into(),
            envelope: Arc::new(env),
        }
    }

    #[tokio::test]
    async fn meeting_history_precedes_current_speech_without_losing_transcript() {
        let mut speech = input_with_vars("s1", "full", &[]);
        let env = Arc::make_mut(&mut speech.envelope);
        env.meta.insert("meeting_id".into(), "meeting".into());
        env.meta
            .insert("stt_transcript".into(), "Jarvis, summarize".into());
        env.payload = FlowValue::Text("Jarvis, summarize".into());
        let mut history = input_with_vars("t1", "text", &[]);
        Arc::make_mut(&mut history.envelope).payload = FlowValue::Text("History".into());
        let out = CombineNodeAdapter::new()
            .execute(&combine_node(Some("\n")), &[speech, history], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.payload.as_text(), Some("History\nJarvis, summarize"));
        assert_eq!(out.meta["stt_transcript"], "Jarvis, summarize");
    }

    #[tokio::test]
    async fn combine_conflicting_values_without_policy_is_error() {
        let adapter = CombineNodeAdapter::new();
        let inputs = vec![
            input_with_vars("a", "full", &[("k", FlowValue::Text("one".into()))]),
            input_with_vars("b", "full", &[("k", FlowValue::Text("two".into()))]),
        ];
        let err = adapter
            .execute(&combine_node(None), &inputs, &stub_ctx())
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("conflicting values for variable 'k'"),
            "{err}"
        );
    }

    fn input(from: &str, port: &str, payload: FlowValue) -> NodeInput {
        NodeInput {
            from_node_id: from.into(),
            from_port: port.into(),
            envelope: Arc::new(FlowEnvelope::with_payload(payload)),
        }
    }

    /// The answers of a laboratory (JSON) and of a model (text).
    fn answers() -> Vec<NodeInput> {
        vec![
            input("lab", "full", FlowValue::Json(json!({"wynik": 84}))),
            input("model", "full", FlowValue::Text("Bez zmian".into())),
        ]
    }

    fn document_node(names: &[(&str, &str, &str)]) -> FlowNode {
        let fields: Vec<Value> = names
            .iter()
            .map(|(from, port, name)| json!({"from": from, "port": port, "name": name}))
            .collect();
        FlowNode {
            config: json!({"result": "fields", "separator": "\n\n", "fields": fields}),
            ..combine_node(None)
        }
    }

    async fn payload(node: &FlowNode, inputs: &[NodeInput]) -> Result<FlowValue> {
        CombineNodeAdapter::new()
            .execute(node, inputs, &stub_ctx())
            .await
            .map(|out| out.payload)
    }

    #[tokio::test]
    async fn a_block_nobody_changed_still_gives_one_text() {
        let joined = "{\"wynik\":84}\n\nBez zmian";
        for config in [
            Value::Null,
            json!({"separator": "\n\n"}),
            json!({"result": "text"}),
        ] {
            let node = FlowNode {
                config,
                ..combine_node(None)
            };
            let given = payload(&node, &answers()).await.unwrap();
            assert_eq!(given.as_text(), Some(joined), "{}", node.config);
            assert_eq!(
                CombineNodeAdapter::new().output_port_type_of(&node, "full"),
                FlowDataType::Text
            );
        }
    }

    #[tokio::test]
    async fn one_document_keeps_json_as_json_and_leaves_out_a_skipped_branch() {
        let node = document_node(&[
            ("lab", "full", "laboratorium"),
            ("model", "full", " opis "),
            ("skipped", "full", "zdjecia"),
        ]);
        let FlowValue::Json(given) = payload(&node, &answers()).await.unwrap() else {
            panic!("one document is JSON")
        };
        assert_eq!(
            given,
            json!({"laboratorium": {"wynik": 84}, "opis": "Bez zmian"})
        );
        assert_eq!(
            CombineNodeAdapter::new().output_port_type_of(&node, "full"),
            FlowDataType::Json
        );
    }

    #[tokio::test]
    async fn a_file_has_no_place_in_one_document() {
        let node = document_node(&[("lab", "full", "zdjęcia")]);
        let image = FlowValue::Image {
            blob_ref: Default::default(),
            mime: "image/png".into(),
            dims: None,
        };
        let error = payload(&node, &[input("lab", "full", image)])
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("combine.file_input \"zdjęcia\":"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn names_that_would_lose_an_input_are_refused_at_save_and_at_run() {
        let def: FlowDefinition = serde_json::from_value(json!({
            "nodes": [],
            "edges": [
                {"from": "lab", "to": "c1", "from_port": "full"},
                {"from": "model", "to": "c1", "from_port": "full"},
            ],
        }))
        .unwrap();
        let no_name = FieldsError::NoName {
            input: "model".into(),
        };
        let same = FieldsError::SameName {
            name: "wynik".into(),
        };
        for (names, refusal) in [
            (vec![("lab", "full", "wynik")], &no_name),
            (
                vec![("lab", "full", "wynik"), ("model", "full", " ")],
                &no_name,
            ),
            (
                vec![("lab", "full", "wynik"), ("model", "failed", "opis")],
                &no_name,
            ),
            (
                vec![("lab", "full", "wynik"), ("model", "full", "wynik ")],
                &same,
            ),
        ] {
            let node = document_node(&names);
            assert_eq!(
                check_fields(&def, &node).as_ref(),
                Err(refusal),
                "{names:?}"
            );
            let error = payload(&node, &answers()).await.unwrap_err();
            assert_eq!(
                error.downcast_ref::<FieldsError>(),
                Some(refusal),
                "{names:?}"
            );
        }
        let node = document_node(&[("lab", "full", "wynik"), ("model", "full", "opis")]);
        assert_eq!(check_fields(&def, &node), Ok(()));
        let unknown = FlowNode {
            config: json!({"result": "xml"}),
            ..combine_node(None)
        };
        assert_eq!(
            check_fields(&def, &unknown),
            Err(FieldsError::UnknownResult("\"xml\"".into()))
        );
    }
}
