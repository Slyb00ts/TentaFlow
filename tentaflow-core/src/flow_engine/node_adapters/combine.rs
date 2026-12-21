// =============================================================================
// Plik: flow_engine/node_adapters/combine.rs
// Opis: CombineNodeAdapter - fan-in node. Konsumuje N incoming edges z
//       roznych branchy flow, czeka az wszystkie wygeneruja envelope, laczy
//       ich tekstowa reprezentacje w jeden output (FlowValue::Text). Zwolniony
//       z R4 (1-input-edge) w validation.rs.
//
//       Metadane (session_id w envelope.meta + ctx.session_id, conversation
//       history, system_prompts) bierze z pierwszego inputu - wszystkie
//       branche zaczynaja od tego samego triggera, wiec metadane sa zwykle
//       identyczne. Payload nadpisany na zlepiony tekst, artifacts z
//       pierwszego inputu zachowane. Variables z wszystkich live branchy
//       scalane per-key polityka z configu (§3.12).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::variable_merge::{merge_ordered, MergeSource};
use crate::flow_engine::types::{FlowDataType, FlowNode};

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
        "combine"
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

        let separator = node
            .config
            .get("separator")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_SEPARATOR);

        // Deterministyczna kolejnosc: po `from_node_id`, zeby ten sam zestaw
        // branchy zawsze laczyl sie tak samo. Inputs nie sa gwarantowanie
        // posortowane przez executor.
        let mut sorted: Vec<&NodeInput> = inputs.iter().collect();
        sorted.sort_by(|a, b| a.from_node_id.cmp(&b.from_node_id));

        // Puste czlony odfiltrowane - inaczej audio (renderowane do "") albo
        // Empty payload zostawialy wiszace separatory w prompcie LLM.
        // A meeting's trigger carries history, while STT carries the current
        // request. Keep the metadata and variable merge order independent of
        // presentation: the STT branch also owns the raw transcript.
        let current = |input: &NodeInput| {
            let meta = &input.envelope.meta;
            meta.contains_key("meeting_id") && meta.contains_key("stt_transcript")
        };
        let parts: Vec<String> = sorted
            .iter()
            .filter(|input| !current(input))
            .chain(sorted.iter().filter(|input| current(input)))
            .map(|inp| envelope_text(&inp.envelope))
            .filter(|s| !s.is_empty())
            .collect();
        let joined = parts.join(separator);

        // Bierzemy envelope z pierwszego (po sortowaniu) brancha jako baze -
        // niesie session_id w meta, conversation context, artifacts. Pozostali
        // branche maja zwykle te same metadane (wspolny trigger), wiec ich
        // meta nie laczymy zeby uniknac konfliktu duplikatow.
        let mut out = (*sorted[0].envelope).clone();
        out.payload = FlowValue::Text(joined);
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

/// Text representation of one incoming envelope. A textual payload wins;
/// otherwise the text travels in the trigger's multimodal seed artifacts
/// (`input_{n}`, e.g. payload=Audio with the typed message in `input_0`), so
/// the first textual one in key order is used - without it the message would
/// vanish because Audio renders to "". Blob placeholders stay the last resort.
fn envelope_text(env: &FlowEnvelope) -> String {
    if is_textual(&env.payload) {
        return flow_value_to_text(&env.payload);
    }
    let mut keys: Vec<&String> = env
        .artifacts
        .iter()
        .filter(|(k, v)| k.starts_with("input_") && is_textual(v))
        .map(|(k, _)| k)
        .collect();
    keys.sort();
    match keys.first() {
        Some(k) => flow_value_to_text(&env.artifacts[*k]),
        None => flow_value_to_text(&env.payload),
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
        env.meta.insert("stt_transcript".into(), "Jarvis, summarize".into());
        env.payload = FlowValue::Text("Jarvis, summarize".into());
        let mut history = input_with_vars("t1", "text", &[]);
        Arc::make_mut(&mut history.envelope).payload = FlowValue::Text("History".into());
        let out = CombineNodeAdapter::new()
            .execute(&combine_node(Some("\n")), &[speech, history], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(envelope_text(&out), "History\nJarvis, summarize");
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
}
