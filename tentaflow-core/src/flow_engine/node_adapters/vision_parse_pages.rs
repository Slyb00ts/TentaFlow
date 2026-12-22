// =============================================================================
// Plik: flow_engine/node_adapters/vision_parse_pages.rs
// Opis: VisionParsePagesNodeAdapter - batch-owy wariant `vision_parse` dla całej
//       gałęzi PDF bez fan-out. Wejście: Json{pages:[blob_refs]} z
//       `pdf_rasterize`; wyjście: Json{pages:[{index,markdown}]} wprost
//       konsumowalne przez `document_merge`. Każdą stronę parsuje TĄ SAMĄ
//       ścieżką vision-chat co `vision_parse` (`parse_image_to_markdown`) -
//       zero duplikacji modelu/HTTP. Cardinality 1:1: lista stron jako JEDEN
//       envelope.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::page_branch::parse_page_blobs;
use crate::flow_engine::node_adapters::vision_parse::{
    parse_image_to_markdown, VisionParseNodeAdapter,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "vision_parse_pages";

pub struct VisionParsePagesNodeAdapter;

impl VisionParsePagesNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for VisionParsePagesNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for VisionParsePagesNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("pages", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("vision_parse_pages: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let pages = parse_page_blobs(envelope)?;
        // Konfiguracja taka jak single `vision_parse` (model/max_tokens/tryb).
        let reader = VisionParseNodeAdapter::reader(node)?;

        // Iterujemy strony sekwencyjnie - jeden envelope, brak fan-out. Każda
        // strona to osobny vision-chat (wspólny `parse_image_to_markdown`).
        let mut out_pages: Vec<serde_json::Value> = Vec::with_capacity(pages.len());
        for page in pages {
            let (markdown, usage) = parse_image_to_markdown(
                ctx,
                node,
                envelope,
                page.blob_ref,
                &reader,
            )
            .await?;
            ctx.usage_sink.record(&node.id, usage);
            out_pages.push(serde_json::json!({
                "index": page.index,
                "markdown": markdown,
            }));
        }

        let count = out_pages.len();
        let mut out = (**envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({ "pages": out_pages }));
        out.meta
            .insert("parsed_pages".to_string(), serde_json::json!(count));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, WindowLlm};
    use serde_json::json;
    use std::sync::Arc;

    /// Pages once went into the evidence as chat answers, so a rule approved for reading
    /// documents never applied to them.
    #[tokio::test]
    async fn every_page_is_recorded_as_document_reading() {
        let llm = WindowLlm::new(None, "# Strona");
        let mut ctx = stub_ctx();
        ctx.llm = llm.clone();
        let node: FlowNode =
            serde_json::from_value(json!({"id": "read", "type": NODE_TYPE})).unwrap();
        let mut envelope = FlowEnvelope::empty();
        envelope.payload = FlowValue::Json(json!({"pages": [{"blob_id": "a"}, {"blob_id": "b"}]}));
        let input = NodeInput {
            from_node_id: "pdf".into(),
            from_port: "images".into(),
            envelope: Arc::new(envelope),
        };
        VisionParsePagesNodeAdapter::new()
            .execute(&node, &[input], &ctx)
            .await
            .unwrap();
        let requests = llm.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            assert_eq!(request.provenance.task_kind, Some("document.parse"));
        }
    }
}
