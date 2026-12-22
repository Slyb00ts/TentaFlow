// =============================================================================
// Plik: flow_engine/node_adapters/document_merge.rs
// Opis: DocumentMergeNodeAdapter - scala per-stronowe wyniki parsowania
//       (markdown vision-parse + bloki regionów/OCR/tabel) w jeden markdown z
//       narastającą numeracją stron (reading-order). Reużywa
//       services::document::merge_page_responses. Input Json {pages:[...]} →
//       output Text (markdown). Bez modelu.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::document::merge_page_responses;
use crate::services::runtime::executor::{DocBlock, DocumentParseResponse};

const NODE_TYPE: &str = "document_merge";

pub struct DocumentMergeNodeAdapter;

impl DocumentMergeNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Parsuje jeden blok layoutu z Json `{class, bbox:[x1,y1,x2,y2], text,
    /// confidence?}`. bbox opcjonalny (gdy brak → zera). Bloki niosą regiony z
    /// detektorów (page_detect) oraz tekst z OCR/table - wszystkie wpadają do
    /// `DocBlock`, który `merge_page_responses` renumeruje per-strona.
    fn parse_block(v: &serde_json::Value) -> DocBlock {
        let class = v
            .get("class")
            .and_then(|c| c.as_str())
            .unwrap_or("Text")
            .to_string();
        let text = v
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        let bbox = v
            .get("bbox")
            .and_then(|b| b.as_array())
            .map(|arr| {
                let mut out = [0.0f32; 4];
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = arr.get(i).and_then(|n| n.as_f64()).unwrap_or(0.0) as f32;
                }
                out
            })
            .unwrap_or([0.0; 4]);
        let confidence = v
            .get("confidence")
            .and_then(|c| c.as_f64())
            .map(|f| f as f32);
        DocBlock {
            page: 0,
            class,
            bbox,
            text,
            confidence,
        }
    }

    /// Parsuje jedną stronę z Json `{index, markdown, blocks:[...]}`. `index` is its place in
    /// the document; a page without one counts by its place on the list. Co najmniej jedno
    /// pole musi nieść treść - pusta strona (bez markdown i bez bloków) i tak
    /// scala się czysto (merge pomija puste markdown), ale wymagamy obecności
    /// `markdown` LUB `blocks`, by złapać błędny kształt wejścia.
    fn parse_page(i: usize, v: &serde_json::Value) -> Result<(u32, DocumentParseResponse)> {
        let markdown = v
            .get("markdown")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let blocks: Vec<DocBlock> = v
            .get("blocks")
            .and_then(|b| b.as_array())
            .map(|arr| arr.iter().map(Self::parse_block).collect())
            .unwrap_or_default();
        if markdown.is_empty() && blocks.is_empty() {
            return Err(anyhow!(
                "document_merge: strona[{i}] nie ma ani 'markdown' ani 'blocks'"
            ));
        }
        let index = match v.get("index") {
            None => i as u32,
            Some(index) => index
                .as_u64()
                .and_then(|index| u32::try_from(index).ok())
                .ok_or_else(|| anyhow!("document_merge: strona[{i}] ma błędny 'index'"))?,
        };
        let page = DocumentParseResponse {
            markdown,
            blocks,
            page_count: 1,
            usage: None,
        };
        Ok((index, page))
    }
}

impl Default for DocumentMergeNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for DocumentMergeNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Text)]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("document_merge: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let obj = match &envelope.payload {
            FlowValue::Json(v) => v,
            other => {
                return Err(anyhow!(
                    "document_merge: payload musi być Json{{pages:[...]}}, dostał {}",
                    other.kind()
                ))
            }
        };
        let pages_json = obj
            .get("pages")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("document_merge: payload Json bez 'pages' (tablica)"))?;
        if pages_json.is_empty() {
            return Err(anyhow!("document_merge: pusta lista 'pages'"));
        }

        let pages = pages_json
            .iter()
            .enumerate()
            .map(|(i, page)| Self::parse_page(i, page))
            .collect::<Result<Vec<_>>>()?;

        let merged = merge_page_responses(pages);
        if merged.markdown.trim().is_empty() {
            return Err(anyhow!("document_merge: scalony markdown jest pusty"));
        }

        let mut out = (**envelope).clone();
        out.meta.insert(
            "merged_block_count".to_string(),
            serde_json::json!(merged.blocks.len()),
        );
        out.payload = FlowValue::Text(merged.markdown);
        Ok(out)
    }
}
