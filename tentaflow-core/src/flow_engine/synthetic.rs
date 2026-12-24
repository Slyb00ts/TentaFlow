// =============================================================================
// Plik: flow_engine/synthetic.rs
// Opis: Buildery synthetic ad-hoc flow definitions dla Universal Flow Gateway
//       (stage 3d). Używane przez FlowDispatcher gdy resolver::resolve_flow
//       zwraca None - admin nie skonfigurował flow dla danego modelu, runtime
//       buduje minimalny trigger→capability→output, model wstawiany z requestu.
//
//       Synthetic flow nie idzie do DB, żyje wyłącznie w runtime.
// =============================================================================

use serde_json::json;

use crate::flow_engine::types::{FlowDefinition, FlowEdge, FlowNode};

/// Synthetic chat flow: trigger → llm(model) → pii_filter → output.
/// `pii_filter` wstawiony domyślnie żeby utrzymać security parity po
/// demolicji wire-layer middleware (Krok 6) - bez node'a synthetic flow
/// wypuściłby raw LLM output bez czyszczenia PII.
pub fn synthetic_chat(model: &str) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            trigger_node(),
            capability_node("llm", "l1", model),
            pii_filter_node(),
            output_node(),
        ],
        edges: vec![
            // Trigger emituje typed payload. Chat = Text, więc trigger.text → llm.in.
            edge("t1", "l1", "text", "in"),
            edge("l1", "p1", "full", "in"),
            // Output ma 6 typed input portow (text/audio/image/video/embedding
            // /other) - pii_filter zwraca Text wiec idziemy do `text`.
            edge("p1", "o1", "full", "text"),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

/// Synthetic vision flow: trigger → vision_llm(model) → pii_filter → output.
/// Używany gdy request niesie obraz (modality="image") a admin nie skonfigurował
/// dedykowanego flow. `vision_llm` konsumuje `FlowValue::Image` payload (trigger
/// emituje go przez port `image`), dokleja prompt + obraz jako multimodal Parts
/// i dispatchuje przez backend - bez tego image payload przeszedłby surowy do
/// output i serializował się jako blob ref zamiast odpowiedzi modelu.
pub fn synthetic_vision(model: &str) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            trigger_node(),
            capability_node("vision_llm", "l1", model),
            pii_filter_node(),
            output_node(),
        ],
        edges: vec![
            // Image payload: trigger.image → vision_llm.in (port `in` ma typ Image).
            edge("t1", "l1", "image", "in"),
            edge("l1", "p1", "full", "in"),
            edge("p1", "o1", "full", "text"),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

/// Synthetic chat-stream flow: trigger → llm(model) → pii_filter →
/// output(stream). LLM emituje przez `stream` port, pii_filter (jako
/// `StreamingNodeAdapter`) przepuszcza i wycina PII per zdanie, sink ma
/// `mode=stream`.
pub fn synthetic_chat_stream(model: &str) -> FlowDefinition {
    let mut output = output_node();
    output.config = json!({ "mode": "stream" });
    FlowDefinition {
        nodes: vec![
            trigger_node(),
            capability_node("llm", "l1", model),
            pii_filter_node(),
            output,
        ],
        edges: vec![
            edge("t1", "l1", "text", "in"),
            edge("l1", "p1", "stream", "in"),
            edge("p1", "o1", "stream", "text"),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

/// Synthetic TTS flow: trigger → tts(model) → output.
pub fn synthetic_tts(model: &str) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            trigger_node(),
            capability_node("tts", "t2", model),
            output_node(),
        ],
        edges: vec![
            edge("t1", "t2", "text", "in"),
            // TTS produkuje Audio → output.audio.
            edge("t2", "o1", "full", "audio"),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

/// Synthetic STT flow: trigger → stt(model) → output.
pub fn synthetic_stt(model: &str) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            trigger_node(),
            capability_node("stt", "s1", model),
            output_node(),
        ],
        edges: vec![
            // STT konsumuje audio, wiec trigger.audio → stt.in.
            edge("t1", "s1", "audio", "in"),
            // STT zwraca tekst transkrypcji → output.text.
            edge("s1", "o1", "full", "text"),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

/// Synthetic embeddings flow: trigger → embeddings(model) → output.
pub fn synthetic_embeddings(model: &str) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            trigger_node(),
            capability_node("embeddings", "e1", model),
            output_node(),
        ],
        edges: vec![
            edge("t1", "e1", "text", "in"),
            // Embeddings produkuje Embedding → output.embedding.
            edge("e1", "o1", "full", "embedding"),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

fn trigger_node() -> FlowNode {
    FlowNode {
        id: "t1".to_string(),
        node_type: "trigger".to_string(),
        config: serde_json::Value::Null,
        position: None,
        label: None,
        region: None,
    }
}

fn capability_node(node_type: &str, id: &str, model: &str) -> FlowNode {
    FlowNode {
        id: id.to_string(),
        node_type: node_type.to_string(),
        config: json!({ "model": model }),
        position: None,
        label: None,
        region: None,
    }
}

fn pii_filter_node() -> FlowNode {
    FlowNode {
        id: "p1".to_string(),
        node_type: "pii_filter".to_string(),
        config: serde_json::Value::Null,
        position: None,
        label: None,
        region: None,
    }
}

fn output_node() -> FlowNode {
    FlowNode {
        id: "o1".to_string(),
        node_type: "output".to_string(),
        config: serde_json::Value::Null,
        position: None,
        label: None,
        region: None,
    }
}

fn edge(from: &str, to: &str, from_port: &str, to_port: &str) -> FlowEdge {
    FlowEdge {
        id: None,
        from: from.to_string(),
        to: to.to_string(),
        label: None,
        condition: None,
        from_port: from_port.to_string(),
        to_port: to_port.to_string(),
        data_type: crate::flow_engine::types::FlowDataType::Any,
        kind: None,
    }
}
