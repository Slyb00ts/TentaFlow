// =============================================================================
// Plik: flow_engine/node_adapters/page_detect_pages.rs
// Opis: PageDetectPagesNodeAdapter - batch-owy wariant `page_detect` dla gałęzi
//       PDF bez fan-out. Wejście: Json{pages:[blob_refs]} z `pdf_rasterize`;
//       wyjście: Json{pages:[{index,blocks:[{class,bbox,confidence}]}]} zgodne z
//       `document_merge` (parse_block). Każdą stronę detektuje TĄ SAMĄ ścieżką
//       co `page_detect` (ctx.documents.infer, task=page_elements). Lista stron
//       to JEDEN envelope (cardinality 1:1).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::page_branch::parse_page_blobs;
use crate::flow_engine::node_adapters::page_detect::PageDetectNodeAdapter;
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "page_detect_pages";
const DEFAULT_MODEL: &str = "rag-page-elements";
const TASK: &str = "page_elements";

pub struct PageDetectPagesNodeAdapter;

impl PageDetectPagesNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Mapuje `DocRegion` na blok layoutu czytany przez `document_merge`:
    /// {class, bbox, confidence}. Regiony layoutu nie niosą tekstu (to robi
    /// OCR/vision-parse), więc blok ma sam region - merge renumeruje go per
    /// strona i pomija pusty markdown.
    fn region_to_block(region: &tentaflow_protocol::DocRegion) -> serde_json::Value {
        serde_json::json!({
            "class": region.class,
            "bbox": region.bbox,
            "confidence": region.score,
        })
    }
}

impl Default for PageDetectPagesNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for PageDetectPagesNodeAdapter {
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
            .ok_or_else(|| anyhow!("page_detect_pages: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let pages = parse_page_blobs(envelope)?;
        let model = PageDetectNodeAdapter::pick_model(node, envelope, DEFAULT_MODEL);

        let mut out_pages: Vec<serde_json::Value> = Vec::with_capacity(pages.len());
        for page in pages {
            let image =
                ctx.blobs.get(&page.blob_ref).await.map_err(|e| {
                    anyhow!("page_detect_pages: pobranie strony {}: {e}", page.index)
                })?;
            if image.is_empty() {
                return Err(anyhow!(
                    "page_detect_pages: pusty obraz strony {}",
                    page.index
                ));
            }
            let result = ctx
                .documents
                .infer(&model, &image, &page.blob_ref.mime, TASK, ctx.provenance())
                .await
                .map_err(|e| {
                    dispatcher_failure(
                        &format!("page_detect_pages: detektor zawiódł (strona {})", page.index),
                        e,
                    )
                })?;
            let blocks: Vec<serde_json::Value> =
                result.regions.iter().map(Self::region_to_block).collect();
            out_pages.push(serde_json::json!({
                "index": page.index,
                "blocks": blocks,
            }));
        }

        let count = out_pages.len();
        let mut out = (**envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({ "pages": out_pages }));
        out.meta
            .insert("detected_pages".to_string(), serde_json::json!(count));
        Ok(out)
    }
}
