// =============================================================================
// Plik: flow_engine/node_adapters/chunk.rs
// Opis: ChunkNodeAdapter - dzieli tekst (markdown) na chunki po zdaniach/
//       akapitach z overlap. Input Text → output Json {chunks:[{text,index}]}.
//       Config `size`/`overlap` (domyślne ze stałych extract.rs). Bez modelu -
//       reużywa `split_into_chunks`.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::document::chunks::split_into_chunks;
use crate::services::document::extract::{CHUNK_OVERLAP_CHARS, CHUNK_SIZE_CHARS};

const NODE_TYPE: &str = "chunk";

pub struct ChunkNodeAdapter;

impl ChunkNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Rozmiar chunka z node.config (domyślnie CHUNK_SIZE_CHARS). 0 → błąd
    /// (chunk zerowej długości nie ma sensu).
    fn pick_size(node: &FlowNode) -> Result<usize> {
        match node.config.get("size").and_then(|v| v.as_u64()) {
            None => Ok(CHUNK_SIZE_CHARS),
            Some(0) => Err(anyhow!("chunk: 'size' musi być > 0")),
            Some(n) => Ok(n as usize),
        }
    }

    /// Overlap z node.config (domyślnie CHUNK_OVERLAP_CHARS). Overlap >= size jest
    /// błędem (chunk składałby się głównie z ogona poprzedniego).
    fn pick_overlap(node: &FlowNode, size: usize) -> Result<usize> {
        let overlap = node
            .config
            .get("overlap")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(CHUNK_OVERLAP_CHARS);
        if overlap >= size {
            return Err(anyhow!(
                "chunk: 'overlap' ({overlap}) musi być mniejszy niż 'size' ({size})"
            ));
        }
        Ok(overlap)
    }
}

impl Default for ChunkNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for ChunkNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("chunk: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let text = match &envelope.payload {
            FlowValue::Text(t) if !t.trim().is_empty() => t.clone(),
            FlowValue::Text(_) | FlowValue::Empty => {
                return Err(anyhow!("chunk: pusty tekst wejściowy"))
            }
            other => {
                return Err(anyhow!(
                    "chunk: payload musi być Text, dostał {}",
                    other.kind()
                ))
            }
        };

        let size = Self::pick_size(node)?;
        let overlap = Self::pick_overlap(node, size)?;

        let place_in_document = node
            .config
            .get("context")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let chunks = if ctx
            .knowledge
            .as_ref()
            .is_some_and(|s| s.addon_ingest().is_some())
        {
            crate::services::document::outline::split_markdown(&text, size, overlap)
        } else if place_in_document {
            crate::services::document::outline::split(&text, size, overlap)
        } else {
            split_into_chunks(&text, size, overlap)
        };
        if chunks.is_empty() {
            return Err(anyhow!("chunk: chunking nie wyprodukował żadnego chunka"));
        }

        let arr: Vec<serde_json::Value> = chunks
            .into_iter()
            .enumerate()
            .map(|(index, text)| serde_json::json!({ "index": index, "text": text }))
            .collect();
        let count = arr.len();

        let mut out = (**envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({ "chunks": arr }));
        out.meta
            .insert("chunk_count".to_string(), serde_json::json!(count));
        Ok(out)
    }
}
