// =============================================================================
// File: flow_engine/node_adapters/graph_fact_vectors.rs
// Purpose: GraphFactVectorsNodeAdapter (NODE_TYPE="graph_fact_vectors") — keeps
//          one vector per fact in use, so a question can find the facts it is
//          about by meaning instead of by the names it happens to spell out.
//          Every fact of the collection that has no vector yet is written as
//          the sentence "source relation target", embedded and stored in a
//          vector namespace of the caller; `rag_graph_seed` searches it.
//
//          The block runs last in the graph branch of an ingest (after
//          `graph_extract` and `graph_conflicts`) and shares their gates. A
//          vector whose fact is gone is not removed here — the store cannot be
//          listed — but by the reader that finds it (`rag_graph_facts`).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "graph_fact_vectors";

/// Namespace the fact vectors live in unless the block names another.
pub(crate) const DEFAULT_FACT_NAMESPACE: &str = "facts";
/// Fields stored beside a fact vector: the three ids that identify the fact.
pub(crate) const FACT_FIELDS: [&str; 3] = ["src", "rel", "dst"];

/// Stable id of a fact's vector (FNV-1a over the three ids), so the same fact
/// is written once however many documents state it. 0 is reserved by the store.
pub(crate) fn fact_ref_id(src: &str, rel: &str, dst: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for part in [src, rel, dst] {
        for b in part.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        // A separator no id contains keeps ("ab","c") apart from ("a","bc").
        hash ^= 0x1f;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash.max(1)
}

pub struct GraphFactVectorsNodeAdapter;

impl GraphFactVectorsNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GraphFactVectorsNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for GraphFactVectorsNodeAdapter {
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
            .ok_or_else(|| anyhow!("graph_fact_vectors adapter: missing input edge"))?;
        let out: FlowEnvelope = (*input.envelope).clone();

        #[cfg(not(feature = "graph"))]
        {
            let _ = (node, ctx);
            Ok(out)
        }

        #[cfg(feature = "graph")]
        {
            use crate::flow_engine::node_adapters::graph_extract::GraphExtractNodeAdapter;
            if !GraphExtractNodeAdapter::graph_enabled(node, &input.envelope)
                || ctx.graph_home.is_none()
            {
                return Ok(out);
            }
            indexing::run(node, &input.envelope, ctx, out).await
        }
    }
}

#[cfg(feature = "graph")]
mod indexing {
    use super::*;
    use crate::flow_engine::dispatchers::EmbeddingsRequest;
    use crate::flow_engine::dispatchers_impl::dispatcher_failure;
    use crate::flow_engine::node_adapters::graph_extract::extraction::{
        addon_scope, org_scope, pick_collection,
    };
    use crate::flow_engine::node_adapters::setting_usize;
    use crate::services::graph::StatedFact;
    use crate::services::vector::backend::{Field, FieldSpec, Metric, UpsertItem};
    use crate::services::vector::error::VectorError;
    use tentaflow_sdk_spec::{FieldType, FieldValue};

    const DEFAULT_MODEL: &str = "rag-embeddings";
    const DEFAULT_BATCH: usize = 64;
    const DEFAULT_MAX_PER_RUN: usize = 2000;

    /// The sentence a fact is embedded as: the names people gave the entities
    /// and the relation in plain words.
    pub(super) fn fact_text(fact: &StatedFact) -> String {
        format!(
            "{} {} {}",
            fact.src_name.trim(),
            fact.rel.replace('_', " "),
            fact.dst_name.trim()
        )
    }

    fn setting_str<'a>(node: &'a FlowNode, key: &str, default: &'a str) -> &'a str {
        node.config
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
    }

    pub(super) async fn run(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        mut out: FlowEnvelope,
    ) -> Result<FlowEnvelope> {
        let org = org_scope(ctx);
        let addon = addon_scope(ctx)?;
        let collection = pick_collection(node);
        let namespace = setting_str(node, "namespace", DEFAULT_FACT_NAMESPACE);
        let model = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                envelope
                    .meta
                    .get("embeddings_model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(DEFAULT_MODEL)
            .to_string();
        let batch = setting_usize(node, "batch_size", DEFAULT_BATCH, 1, 512);
        let max_per_run = setting_usize(node, "max_facts_per_run", DEFAULT_MAX_PER_RUN, 1, 100_000);

        let facts = ctx
            .graph
            .facts_in_use(&org, addon, &collection)
            .map_err(|e| anyhow!("graph_fact_vectors adapter: reading facts: {e}"))?;
        let total = facts.len();
        let stored = match ctx.vectors.get(&org, addon, namespace) {
            Ok(backend) => Some(backend),
            Err(VectorError::NamespaceNotFound { .. }) => None,
            Err(e) => return Err(anyhow!("graph_fact_vectors adapter: {e}")),
        };
        let mut missing: Vec<(u64, StatedFact)> = facts
            .into_iter()
            .map(|f| (fact_ref_id(&f.src, &f.rel, &f.dst), f))
            .filter(|(id, _)| !stored.as_ref().is_some_and(|b| b.has_ref(*id)))
            .collect();
        let waiting = missing.len().saturating_sub(max_per_run);
        missing.truncate(max_per_run);

        let field_specs: Vec<FieldSpec> = FACT_FIELDS
            .iter()
            .map(|name| FieldSpec {
                name: name.to_string(),
                field_type: FieldType::Str,
                indexed: false,
            })
            .collect();
        let mut written = 0usize;
        for part in missing.chunks(batch) {
            let response = ctx
                .embeddings
                .embed(EmbeddingsRequest {
                    model: model.clone(),
                    inputs: part.iter().map(|(_, f)| fact_text(f)).collect(),
                    dimensions: None,
                    encoding_format: None,
                    user: None,
                    extra: serde_json::Map::new(),
                    user_id: ctx.user_id.clone(),
                    user_role: ctx.user_role.clone(),
                    flow_depth: ctx.subflow_depth,
                    provenance: ctx.provenance(),
                })
                .await
                .map_err(|e| dispatcher_failure("graph_fact_vectors: dispatcher failed", e))?;
            if response.vectors.len() != part.len() || response.vectors.iter().any(|v| v.is_empty())
            {
                return Err(anyhow!(
                    "graph_fact_vectors adapter: the embeddings backend returned {} vectors for {} facts",
                    response.vectors.len(),
                    part.len()
                ));
            }
            ctx.usage_sink.record(&node.id, response.usage);

            let fields: Vec<Vec<Field>> = part
                .iter()
                .map(|(_, f)| {
                    FACT_FIELDS
                        .iter()
                        .zip([&f.src, &f.rel, &f.dst])
                        .map(|(name, value)| Field {
                            name: name.to_string(),
                            value: FieldValue::Str(value.clone()),
                        })
                        .collect()
                })
                .collect();
            let items: Vec<UpsertItem<'_>> = part
                .iter()
                .zip(&response.vectors)
                .zip(&fields)
                .map(|(((id, _), vector), fields)| UpsertItem {
                    ref_id: *id,
                    vector,
                    fields,
                    sparse: None,
                })
                .collect();
            ctx.vectors
                .upsert_batch_with_quota(
                    &org,
                    addon,
                    namespace,
                    response.vectors[0].len() as u32,
                    Metric::Cosine,
                    &field_specs,
                    false,
                    &items,
                    ctx.vector_home.as_deref(),
                )
                .map_err(|e| anyhow!("graph_fact_vectors adapter: storing vectors: {e}"))?;
            written += part.len();
        }

        tracing::info!(
            node = %node.id,
            %model,
            facts = total,
            written,
            waiting,
            "graph fact vectors written"
        );
        out.meta
            .insert("graph_fact_vectors_written".into(), serde_json::json!(written));
        out.meta
            .insert("graph_fact_vectors_waiting".into(), serde_json::json!(waiting));
        Ok(out)
    }
}

#[cfg(all(test, feature = "graph"))]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::{
        EmbeddingsDispatcher, EmbeddingsRequest, EmbeddingsResponse,
    };
    use crate::flow_engine::envelope::TokenUsage;
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, stub_graph, stub_vectors};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const ORG: &str = "org-1";
    const ADDON: &str = "ps-p1";
    const KG: &str = "kg_active";

    #[derive(Default)]
    struct RecordingEmbeddings {
        seen: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl EmbeddingsDispatcher for RecordingEmbeddings {
        async fn embed(&self, req: EmbeddingsRequest) -> Result<EmbeddingsResponse> {
            let mut seen = self.seen.lock().unwrap();
            let vectors = req
                .inputs
                .iter()
                .map(|text| {
                    seen.push(text.clone());
                    vec![text.len() as f32, 1.0, 0.5]
                })
                .collect();
            Ok(EmbeddingsResponse {
                vectors,
                usage: TokenUsage::default(),
            })
        }
    }

    fn node() -> FlowNode {
        FlowNode {
            id: "fv1".into(),
            node_type: NODE_TYPE.into(),
            config: json!({}),
            position: None,
            label: None,
            region: None,
        }
    }

    fn input() -> NodeInput {
        NodeInput {
            from_node_id: "prev".into(),
            from_port: "full".into(),
            envelope: Arc::new(FlowEnvelope::empty()),
        }
    }

    #[tokio::test]
    async fn every_fact_in_use_gets_one_vector_and_only_once() {
        let home = tempfile::tempdir().unwrap();
        let graph = stub_graph();
        graph.ensure_collection_at(ORG, ADDON, KG, home.path()).unwrap();
        for (id, name) in [("norda", "Norda"), ("sopot", "Sopot"), ("anna_lis", "Anna Lis")] {
            graph
                .upsert_node_with_quota(ORG, ADDON, KG, id, "x", &json!({ "name": name }).to_string(), "{}")
                .unwrap();
        }
        let fact = |rel: &str, dst: &str, props: &str| {
            graph
                .upsert_edge_with_quota(ORG, ADDON, KG, "norda", rel, dst, 1.0, props, "{}")
                .unwrap();
        };
        fact("ma_siedzibe_w", "sopot", "{}");
        fact("ma_prezesa", "anna_lis", crate::services::graph::PENDING_PROPS);

        let embeddings = Arc::new(RecordingEmbeddings::default());
        let mut ctx = stub_ctx();
        ctx.org_id = Some(ORG.into());
        ctx.addon_id = Some(ADDON.into());
        ctx.graph = graph.clone();
        ctx.graph_home = Some(home.path().to_path_buf());
        ctx.vectors = stub_vectors();
        ctx.embeddings = embeddings.clone();

        let adapter = GraphFactVectorsNodeAdapter::new();
        let out = adapter.execute(&node(), &[input()], &ctx).await.unwrap();
        assert_eq!(out.meta["graph_fact_vectors_written"], json!(1));
        assert_eq!(
            *embeddings.seen.lock().unwrap(),
            vec!["Norda ma siedzibe w Sopot".to_string()],
            "a fact waiting for its relation to recur is not searchable yet"
        );
        let stored = ctx.vectors.get(ORG, ADDON, DEFAULT_FACT_NAMESPACE).unwrap();
        assert!(stored.has_ref(fact_ref_id("norda", "ma_siedzibe_w", "sopot")));

        // The second run finds the vector in place and embeds only what is new.
        graph
            .set_fact_props(ORG, ADDON, KG, "norda", "ma_prezesa", "anna_lis", "{}")
            .unwrap();
        let out = adapter.execute(&node(), &[input()], &ctx).await.unwrap();
        assert_eq!(out.meta["graph_fact_vectors_written"], json!(1));
        assert_eq!(embeddings.seen.lock().unwrap().len(), 2);
        assert_eq!(stored.count(), 2);
    }

    #[test]
    fn fact_ids_keep_the_parts_apart() {
        assert_ne!(fact_ref_id("ab", "c", "d"), fact_ref_id("a", "bc", "d"));
        assert_eq!(fact_ref_id("a", "b", "c"), fact_ref_id("a", "b", "c"));
    }
}
