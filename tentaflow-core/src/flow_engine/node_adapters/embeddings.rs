// =============================================================================
// Plik: flow_engine/node_adapters/embeddings.rs
// Opis: EmbeddingsNodeAdapter - wektoryzacja tekstu z payload. Single-input
//       (Text) → FlowValue::Embedding. Wsparcie batch (JSON tablica tekstów
//       w payload albo w artifacts['inputs']) zostaje na stage 2 razem z
//       Many cardinality.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers::EmbeddingsRequest;
use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "embeddings";

/// Envelope key naming the model behind the question's vector (an alias
/// resolved to its target), stamped next to `rag_query_text`.
pub const META_QUERY_EMBEDDING_MODEL: &str = "rag_query_embedding_model";

pub struct EmbeddingsNodeAdapter;

impl EmbeddingsNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_model(node: &FlowNode, envelope: &FlowEnvelope) -> Result<String> {
        if let Some(m) = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        if let Some(m) = envelope
            .meta
            .get("embeddings_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        Err(anyhow!(
            "embeddings adapter: no model - node config 'model' nor envelope.meta['embeddings_model']"
        ))
    }

    fn payload_text(envelope: &FlowEnvelope) -> Result<String> {
        match &envelope.payload {
            FlowValue::Text(t) if !t.is_empty() => Ok(t.clone()),
            FlowValue::Text(_) | FlowValue::Empty => {
                Err(anyhow!("embeddings adapter: empty input text"))
            }
            other => Err(anyhow!(
                "embeddings adapter: payload must be Text, got {}",
                other.kind()
            )),
        }
    }
}

impl Default for EmbeddingsNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for EmbeddingsNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        // Single-input case zwraca Embedding. Batch case (Json) wraca w
        // Etap 3 razem z cardinality > 1.
        vec![PortSpec::new("full", FlowDataType::Embedding)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("embeddings adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let model = Self::pick_model(node, envelope)?;
        // Stage 3d-0b-3-fix: batch path - envelope.meta["embeddings_inputs"]
        // (JSON array) seedowane przez embeddings_request_to_initial_envelope
        // dla EmbeddingInput::Multiple. Single-input fallback do payload.
        let inputs: Vec<String> = match envelope
            .meta
            .get("embeddings_inputs")
            .and_then(|v| v.as_array())
        {
            Some(arr) if !arr.is_empty() => arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect(),
            _ => vec![Self::payload_text(envelope)?],
        };
        if inputs.is_empty() {
            return Err(anyhow!("embeddings adapter: zero inputs"));
        }
        let dimensions = node
            .config
            .get("dimensions")
            .and_then(|v| v.as_u64())
            .or_else(|| envelope.meta.get("dimensions").and_then(|v| v.as_u64()))
            .map(|n| n as u32);
        let encoding_format = node
            .config
            .get("encoding_format")
            .and_then(|v| v.as_str())
            .or_else(|| {
                envelope
                    .meta
                    .get("encoding_format")
                    .and_then(|v| v.as_str())
            })
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let user = envelope
            .meta
            .get("embeddings_user")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let extra = envelope
            .meta
            .get("embeddings_extra")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let batch_count = inputs.len();
        let req_model = model.clone();
        let req = EmbeddingsRequest {
            model,
            inputs,
            dimensions,
            encoding_format,
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            user,
            extra,
            flow_depth: ctx.subflow_depth,
            // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
            provenance: ctx.provenance(),
        };

        let response = ctx
            .embeddings
            .embed(req)
            .await
            .map_err(|e| dispatcher_failure("embeddings adapter: dispatcher failed", e))?;

        if response.vectors.is_empty() {
            return Err(anyhow!("embeddings adapter: backend returned 0 vectors"));
        }
        if response.vectors.iter().any(|v| v.is_empty()) {
            return Err(anyhow!("embeddings adapter: backend returned empty vector"));
        }

        ctx.usage_sink.record(&node.id, response.usage);

        let mut out: FlowEnvelope = (**envelope).clone();
        // RAG E2.1 - zachowaj ORYGINALNY tekst zapytania w meta ZANIM payload
        // zostanie zamieniony na Embedding. Po tym węźle tekst pytania ginie
        // (payload = wektor), a reranker (vector→reranker→combine) potrzebuje go
        // jako `query` do cross-encodera. Meta propaguje się przez vector→reranker
        // (każdy klonuje envelope bazowy). Stash tylko dla single-input path -
        // batch embeddingów nie ma jednego "query text".
        if batch_count == 1 {
            if let FlowValue::Text(t) = &envelope.payload {
                if !t.is_empty() {
                    out.meta.insert(
                        "rag_query_text".to_string(),
                        serde_json::Value::String(t.clone()),
                    );
                    // The model behind the question's vector, so a search can
                    // tell whether an index embedded elsewhere measures the
                    // same space (equal dimensions do not prove it).
                    out.meta.insert(
                        META_QUERY_EMBEDDING_MODEL.to_string(),
                        serde_json::Value::String(
                            super::tentagraf_openie::target_model(&req_model),
                        ),
                    );
                }
            }
        }
        if batch_count > 1 || response.vectors.len() > 1 {
            // Batch payload - Json shape akceptowany przez
            // converter::flow_outcome_to_embedding_response::parse_embedding_batch.
            let arr: Vec<serde_json::Value> = response
                .vectors
                .into_iter()
                .map(|v| {
                    serde_json::Value::Array(
                        v.into_iter()
                            .filter_map(|f| serde_json::Number::from_f64(f as f64))
                            .map(serde_json::Value::Number)
                            .collect(),
                    )
                })
                .collect();
            out.payload = FlowValue::Json(serde_json::json!({ "embeddings": arr }));
        } else {
            // Single-vector legacy path - payload Embedding bezpośrednio.
            out.payload = FlowValue::Embedding(response.vectors.into_iter().next().unwrap());
        }
        Ok(out)
    }
}
