// =============================================================================
// Plik: flow_engine/node_adapters/ocr_pages.rs
// Opis: OcrPagesNodeAdapter - batch-owy wariant `ocr` dla gałęzi PDF bez
//       fan-out. Wejście: Json{pages:[blob_refs]} z `pdf_rasterize`; wyjście:
//       Json{pages:[{index,markdown}]} (tekst strony w reading-order jako
//       markdown), wprost konsumowalne przez `document_merge`. Każdą stronę OCR
//       przez TĄ SAMĄ ścieżkę co `ocr` (ctx.documents.infer task=ocr +
//       `OcrNodeAdapter::spans_to_text`). Lista stron to JEDEN envelope
//       (cardinality 1:1).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::ocr::OcrNodeAdapter;
use crate::flow_engine::node_adapters::page_branch::parse_page_blobs;
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "ocr_pages";
const TASK: &str = "ocr";

pub struct OcrPagesNodeAdapter;

impl OcrPagesNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for OcrPagesNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for OcrPagesNodeAdapter {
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
            .ok_or_else(|| anyhow!("ocr_pages: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let pages = parse_page_blobs(envelope)?;
        let model = OcrNodeAdapter::pick_model(node, envelope);

        let mut out_pages: Vec<serde_json::Value> = Vec::with_capacity(pages.len());
        for page in pages {
            let image = ctx
                .blobs
                .get(&page.blob_ref)
                .await
                .map_err(|e| anyhow!("ocr_pages: pobranie strony {}: {e}", page.index))?;
            if image.is_empty() {
                return Err(anyhow!("ocr_pages: pusty obraz strony {}", page.index));
            }
            let result = ctx
                .documents
                .infer(&model, &image, &page.blob_ref.mime, TASK, ctx.provenance())
                .await
                .map_err(|e| {
                    dispatcher_failure(&format!("ocr_pages: OCR zawiódł (strona {})", page.index), e)
                })?;
            let markdown = OcrNodeAdapter::spans_to_text(&result.regions);
            out_pages.push(serde_json::json!({
                "index": page.index,
                "markdown": markdown,
            }));
        }

        let count = out_pages.len();
        let mut out = (**envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({ "pages": out_pages }));
        out.meta
            .insert("ocr_pages".to_string(), serde_json::json!(count));
        Ok(out)
    }
}
