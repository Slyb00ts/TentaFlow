// =============================================================================
// Plik: flow_engine/node_adapters/embed_chunks.rs
// Opis: EmbedChunksNodeAdapter - mostek chunk→store. Bierze listę chunków
//       {index,text} z `chunk`, woła embeddings dispatcher (batch, jeden call
//       na cały dokument) i dokłada `embedding:[f32]` do KAŻDEGO chunka,
//       zachowując index+text. Wyjście pasuje wprost do `store.parse_chunks`.
//       Input: in(Json {chunks:[{index,text}]}) → output: full(Json
//       {chunks:[{index,text,embedding:[f32]}]}). Bez własnego HTTP - reużywa
//       `ctx.embeddings` jak `embeddings.rs`.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers::EmbeddingsRequest;
use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "embed_chunks";
/// Domyślny alias modelu embeddingów ingestu RAG. Alias rozwiązuje failover
/// dispatchera do realnego serwisu, więc - jak w innych węzłach ingestu - brak
/// konfiguracji NIE jest błędem (węzeł ma ustaloną rolę w flow).
const DEFAULT_MODEL: &str = "rag-embeddings";

/// Jeden sparsowany chunk wejściowy: index (stabilny dla `store.ref_id_for`) +
/// tekst do wektoryzacji. Trzymamy razem, bo po embeddingach składamy z powrotem
/// obiekt {index,text,embedding} w tej samej kolejności.
struct InputChunk {
    index: u64,
    text: String,
}

pub struct EmbedChunksNodeAdapter;

impl EmbedChunksNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Model-picking wzorem `embeddings`/`vision_parse`: node.config['model'] >
    /// envelope.meta['embeddings_model'] > domyślny alias `rag-embeddings`.
    fn pick_model(node: &FlowNode, envelope: &FlowEnvelope) -> String {
        if let Some(m) = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
        if let Some(m) = envelope
            .meta
            .get("embeddings_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
        DEFAULT_MODEL.to_string()
    }

    /// Parsuje wejściowe `{chunks:[{index,text}]}`. WALIDACJA-PRZED-WYWOŁANIEM:
    /// wszystkie chunki sprawdzamy przed jednym batch-callem embeddingów - pusty
    /// tekst chunka to błąd (wektor pustego tekstu nie ma sensu w retrievalu).
    fn parse_chunks(envelope: &FlowEnvelope) -> Result<Vec<InputChunk>> {
        let obj = match &envelope.payload {
            FlowValue::Json(v) => v,
            other => {
                return Err(anyhow!(
                    "embed_chunks: payload musi być Json{{chunks:[...]}}, dostał {}",
                    other.kind()
                ))
            }
        };
        let items = obj
            .get("chunks")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("embed_chunks: payload Json bez 'chunks' (tablica)"))?;
        if items.is_empty() {
            return Err(anyhow!("embed_chunks: pusta lista 'chunks'"));
        }
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let index = item
                .get("index")
                .and_then(|v| v.as_u64())
                .unwrap_or(i as u64);
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("embed_chunks: chunk[{i}] brak 'text'"))?;
            if text.trim().is_empty() {
                return Err(anyhow!("embed_chunks: chunk[{i}] ma pusty 'text'"));
            }
            out.push(InputChunk {
                index,
                text: text.to_string(),
            });
        }
        Ok(out)
    }
}

impl Default for EmbedChunksNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for EmbedChunksNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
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
            .ok_or_else(|| anyhow!("embed_chunks: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let chunks = Self::parse_chunks(envelope)?;
        let model = Self::pick_model(node, envelope);

        let dimensions = node
            .config
            .get("dimensions")
            .and_then(|v| v.as_u64())
            .or_else(|| envelope.meta.get("dimensions").and_then(|v| v.as_u64()))
            .map(|n| n as u32);

        let texts: Vec<_> = chunks.iter().map(|c| c.text.clone()).collect();
        let bound = ctx.knowledge.as_ref().and_then(|s| s.addon_ingest());
        let cache_key = bound.map(|d| format!("{}:{dimensions:?}", d.model));
        let cached = match (bound, &cache_key) {
            (Some(doc), Some(key)) => {
                anyhow::ensure!(
                    model == DEFAULT_MODEL,
                    "unexpected embedding alias for addon source"
                );
                doc.cache.embeddings(key, &texts)?
            }
            _ => vec![None; texts.len()],
        };
        let missing: Vec<_> = texts
            .iter()
            .zip(&cached)
            .filter(|(_, vector)| vector.is_none())
            .map(|(text, _)| text.clone())
            .collect();
        let mut fresh = if missing.is_empty() {
            Vec::new()
        } else {
            let count = missing.len();
            // The cache belongs to the target chosen at ingest start.
            // Re-resolving its alias here could store another model's vectors.
            let mut provenance = ctx.provenance();
            provenance.exact_model |= bound.is_some();
            let req = EmbeddingsRequest {
                model: bound.map_or(model, |doc| doc.model.clone()),
                inputs: missing,
                dimensions,
                encoding_format: None,
                user: None,
                extra: serde_json::Map::new(),
                user_id: ctx.user_id.clone(),
                user_role: ctx.user_role.clone(),
                flow_depth: ctx.subflow_depth,
                provenance,
            };
            let response = ctx
                .embeddings
                .embed(req)
                .await
                .map_err(|e| dispatcher_failure("embed_chunks: dispatcher failed", e))?;
            anyhow::ensure!(
                response.vectors.len() == count,
                "embed_chunks: backend zwrócił {} wektorów dla {} chunków",
                response.vectors.len(),
                count
            );
            ctx.usage_sink.record(&node.id, response.usage);
            response.vectors
        }
        .into_iter();
        let vectors: Vec<_> = cached
            .into_iter()
            .map(|vector| vector.unwrap_or_else(|| fresh.next().expect("verified batch size")))
            .collect();
        if vectors.iter().any(|v| v.is_empty()) {
            return Err(anyhow!("embed_chunks: backend zwrócił pusty wektor"));
        }
        // A non-finite component cannot travel as a JSON number; dropping it
        // would hand `store` (and TentaGraf) a vector of a different width
        // that still looks valid. One width per document, too: two would put
        // the fragments of one file into two embedding spaces.
        let dim = vectors[0].len();
        if let Some(i) = vectors
            .iter()
            .position(|v| v.len() != dim || v.iter().any(|f| !f.is_finite()))
        {
            return Err(anyhow!(
                "embed_chunks: the backend returned an invalid vector for chunk {i} \
                 (non-finite value or a width other than {dim})"
            ));
        }

        if let (Some(doc), Some(key)) = (bound, cache_key) {
            doc.cache.remember_chunks(&key, &texts, &vectors)?;
        }

        // Składamy z powrotem {index,text,embedding} w kolejności wejścia - store
        // czyta `embedding` jako tablicę liczb (store.parse_chunks).
        let out_chunks: Vec<serde_json::Value> = chunks
            .into_iter()
            .zip(vectors)
            .map(|(chunk, vector)| {
                let embedding: Vec<serde_json::Value> =
                    vector.into_iter().map(serde_json::Value::from).collect();
                serde_json::json!({
                    "index": chunk.index,
                    "text": chunk.text,
                    "embedding": embedding,
                })
            })
            .collect();
        let count = out_chunks.len();

        let mut out = (**envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({ "chunks": out_chunks }));
        out.meta
            .insert("embedded_chunks".to_string(), serde_json::json!(count));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::{EmbeddingsDispatcher, EmbeddingsResponse};
    use crate::flow_engine::envelope::TokenUsage;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Arc;

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "ec1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(payload: FlowValue) -> NodeInput {
        let mut env = FlowEnvelope::empty();
        env.payload = payload;
        NodeInput {
            from_node_id: "chunk".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    /// Returns one fixed vector per chunk, so a test can hand the block a
    /// broken one.
    struct FixedEmbeddings(Vec<Vec<f32>>);

    #[async_trait]
    impl EmbeddingsDispatcher for FixedEmbeddings {
        async fn embed(&self, _req: EmbeddingsRequest) -> Result<EmbeddingsResponse> {
            Ok(EmbeddingsResponse {
                vectors: self.0.clone(),
                usage: TokenUsage::default(),
            })
        }
    }

    /// A NaN used to be dropped from the JSON number list, leaving a vector
    /// one component short that `store` then wrote as if it were whole.
    #[tokio::test]
    async fn a_non_finite_or_narrower_vector_fails_the_block() {
        let payload = || {
            FlowValue::Json(json!({"chunks": [
                {"index": 0, "text": "pierwszy"},
                {"index": 1, "text": "drugi"},
            ]}))
        };
        for vectors in [
            vec![vec![0.1, 0.2], vec![f32::NAN, 0.2]],
            vec![vec![0.1, 0.2], vec![0.1, f32::INFINITY]],
            vec![vec![0.1, 0.2], vec![0.3]],
        ] {
            let mut ctx = stub_ctx();
            ctx.embeddings = Arc::new(FixedEmbeddings(vectors.clone()));
            let err = EmbedChunksNodeAdapter::new()
                .execute(&node(json!({"model": "m"})), &[input(payload())], &ctx)
                .await
                .expect_err("a broken vector must not reach store");
            assert!(err.to_string().contains("invalid vector for chunk 1"), "{err}");
        }
    }
}
