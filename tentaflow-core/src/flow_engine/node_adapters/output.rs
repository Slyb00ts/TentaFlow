// =============================================================================
// Plik: flow_engine/node_adapters/output.rs
// Opis: OutputNodeAdapter - terminal sink flow. Ma 7 typed input portów (text
//       / audio / image / video / embedding / json / other) - kazdy branch flow moze
//       zwrocic inny typ danych w jednej odpowiedzi (np. tekst + audio
//       razem). Zwolniony z R4 (1-input-edge) zeby N branchy moglo wpadac
//       jednoczesnie. Adapter w tym kroku przepuszcza envelope z primary
//       inputu (text→audio→image→video→embedding→json→other priorytet); pelne
//       multimodal merge (multi-payload envelope) wraca w nastepnym kroku.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub struct OutputNodeAdapter;

impl OutputNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for OutputNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

// 7 typed input portów per modality + 1 output port `full` z typem `Any`
// (output moze zwrocic dowolna kombinacje typow w envelope.payload +
// envelope.artifacts; konsument output'u to caller flow_engine, nie inny
// node, wiec out_port_type nie jest egzekwowany przez R8).

/// Priorytet portow przy wyborze primary envelope gdy do output trafia kilka
/// branchy. Modyfikacje listy zmieniaja kolejnosc fallback'a.
const PORT_PRIORITY: &[&str] = &[
    "text",
    "audio",
    "image",
    "video",
    "embedding",
    "json",
    "other",
];

/// Meta key selecting the terminal shape of the answer. It lives in `meta`, not
/// in the node config, because ONE shell serves two callers: the RAG addon asks
/// blocking and needs `{answer, citations}` in the payload, while the project
/// chat streams the same graph and needs the payload untouched. A shell pinned
/// to one shape in its config could only ever serve one of them.
pub const OUTPUT_MODE_META: &str = "output_mode";

/// `meta[OUTPUT_MODE_META]` value that serializes `{answer, citations}` from
/// `meta["rag_citations"]` into the Text payload.
pub const OUTPUT_MODE_CITATIONS: &str = "citations";

/// `meta[OUTPUT_MODE_META]` value that leaves the payload as produced. Any
/// value other than [`OUTPUT_MODE_CITATIONS`] - and an absent key - resolves
/// here, so a flow that never heard of the RAG shell is untouched.
pub const OUTPUT_MODE_STREAM: &str = "stream";

#[async_trait]
impl NodeAdapter for OutputNodeAdapter {
    fn node_type(&self) -> &str {
        "output"
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("text", FlowDataType::Text),
            PortSpec::new("audio", FlowDataType::Audio),
            PortSpec::new("image", FlowDataType::Image),
            PortSpec::new("video", FlowDataType::Video),
            PortSpec::new("embedding", FlowDataType::Embedding),
            PortSpec::new("json", FlowDataType::Json),
            PortSpec::new("other", FlowDataType::Other),
        ]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Any)]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        if inputs.is_empty() {
            return Err(anyhow!("output node requires >=1 input edge"));
        }
        // Wybor primary envelope: pierwszy input ktorego `to_port` (= nazwa
        // wlasnego typed input portu, niesiona w `NodeInput.from_port` ale to
        // OD producenta - uzywamy `find_by_port`/inputs.iter() z preferencja
        // PORT_PRIORITY). NodeInput nie niesie `to_port` (jest implicit na
        // konsumencie), ale my wiemy ze edge.to_port to nasz input port. W
        // executor.rs build_inputs przekazuje wszystkie krawedzie incoming -
        // dopasowanie po typie payloadu jest najprostszym sygnałem.
        let mut primary: Option<FlowEnvelope> = None;
        'outer: for prio in PORT_PRIORITY {
            let prio_type = self.input_port_type(prio);
            for inp in inputs {
                let payload_kind =
                    crate::flow_engine::types::FlowDataType::from_value(&inp.envelope.payload);
                if payload_kind == Some(prio_type) {
                    primary = Some((*inp.envelope).clone());
                    break 'outer;
                }
            }
        }
        // Zaden input nie pasuje do typed portow - zwroc pierwszy (Any
        // fallback, np. Empty).
        let mut out = primary.unwrap_or_else(|| (*inputs[0].envelope).clone());

        // Citation mode: the envelope carries the real retrieval hits in
        // meta["rag_citations"], so the answer is serialized as `{answer,
        // citations}` JSON into the Text payload - the caller gets the LLM text
        // TOGETHER with exactly what retrieval returned (one source of truth,
        // no second SELECT). The mode comes from meta; `rag_finalize` seeds the
        // RAG default and an entry point that streams stamps `stream` instead,
        // so a generic flow (no mode in meta) stays a passthrough.
        let emit = out
            .meta
            .get(OUTPUT_MODE_META)
            .and_then(|v| v.as_str())
            .is_some_and(|m| m == OUTPUT_MODE_CITATIONS);
        if emit {
            if let (Some(answer), Some(citations)) = (
                out.payload.as_text().map(str::to_string),
                out.meta.get("rag_citations").cloned(),
            ) {
                let wrapped = serde_json::json!({
                    "answer": answer,
                    "citations": citations,
                });
                out.payload = FlowValue::Text(serde_json::to_string(&wrapped).unwrap_or(answer));
            }
        }
        Ok(out)
    }
}
