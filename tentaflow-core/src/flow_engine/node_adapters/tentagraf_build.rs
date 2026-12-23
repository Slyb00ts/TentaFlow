// ===== File: flow_engine/node_adapters/tentagraf_build.rs - writes one document's TentaGraf contribution =====
//
// Last block of the TentaGraf branch. Takes the fragments `store` wrote, with
// the entities and triples `tentagraf_openie` attached, and hands them to
// `services::tentagraf::build_document`: normalization, embeddings of the
// entities and facts the graph does not hold yet, synonym pairs, and one
// short transaction in the knowledge source's database replacing whatever the
// previous version of the document contributed.
//
// The passage vector is the fragment's dense vector from `embed`, so the
// graph and the dense index share one embedding space and one set of
// `ref_id`s. Same gates as `tentagraf_openie`, with one write when the switch
// is off: a document `store` just wrote again loses its old graph row, so the
// graph never claims to cover text it was not built from.

use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::flow_engine::dispatchers::embeddings::EmbeddingsRequest;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::model_call;
use crate::flow_engine::node_adapters::setting_usize;
use crate::flow_engine::node_adapters::tentagraf_openie::{
    document_id, fragments, graph_source, target_model, tentagraf_enabled,
    DEFAULT_CALL_TIMEOUT_SECS,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::tentagraf::openie::{Extraction, OpenIeState};
use crate::services::tentagraf::synonyms::SynonymSettings;
use crate::services::tentagraf::{
    self, BuildSettings, DocumentInput, EmbeddingIdentity, FragmentInput, FragmentOpenIe,
    TextEmbedder,
};

pub const NODE_TYPE: &str = "tentagraf_build";

/// Embedding alias of the graph: the one `embed` uses for the dense index.
pub const DEFAULT_EMBEDDING_MODEL: &str = "rag-embeddings";

/// The run's embeddings dispatcher as a TentaGraf embedder; every request is
/// a step on the Events log with its own deadline.
struct FlowEmbedder<'a> {
    node: &'a FlowNode,
    ctx: &'a ExecutionContext,
    model: String,
    timeout: Duration,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl TextEmbedder for FlowEmbedder<'_> {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let bound = self.ctx.knowledge.as_ref().and_then(|s| s.addon_ingest());
        if let Some(doc) = bound {
            let key = format!("graph:{}", doc.model);
            let cached = doc.cache.embeddings(&key, texts)?;
            if cached.iter().all(Option::is_some) {
                return Ok(cached.into_iter().flatten().collect());
            }
        }
        let n = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut provenance = self.ctx.provenance();
        provenance.exact_model |= bound.is_some();
        if let Some(lineage) = &mut provenance.lineage {
            lineage.texts = crate::compliance::governance::material::Texts::Stored;
        }
        let request = EmbeddingsRequest {
            model: self.model.clone(),
            inputs: texts.to_vec(),
            dimensions: None,
            encoding_format: None,
            user: None,
            extra: serde_json::Map::new(),
            user_id: self.ctx.user_id.clone(),
            user_role: self.ctx.user_role.clone(),
            flow_depth: self.ctx.subflow_depth,
            provenance,
        };
        let timeout = self.timeout;
        let model = self.model.clone();
        let count = texts.len();
        model_call::step(
            self.node,
            self.ctx,
            format!("{}/embeddings#{n}", self.node.id),
            "embeddings",
            // Entity names and fact texts are document content; the log
            // keeps the size of the request only.
            move || json!({ "model": model, "texts": count }).to_string(),
            |vectors: &Vec<Vec<f32>>| {
                json!({
                    "vectors": vectors.len(),
                    "dim": vectors.first().map_or(0, Vec::len),
                })
                .to_string()
            },
            async move {
                match tokio::time::timeout(timeout, self.ctx.embeddings.embed(request)).await {
                    Ok(response) => Ok(response?.vectors),
                    Err(_) => Err(anyhow!(
                        "{NODE_TYPE}: embeddings call exceeded {} s",
                        timeout.as_secs()
                    )),
                }
            },
        )
        .await
    }
}

pub struct TentaGrafBuildNodeAdapter;

impl TentaGrafBuildNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn settings(node: &FlowNode) -> BuildSettings {
        let defaults = SynonymSettings::default();
        BuildSettings {
            embed_batch: setting_usize(node, "embed_batch", 64, 1, 512),
            align_inflected_ends: node
                .config
                .get("align_inflected_ends")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            synonyms: SynonymSettings {
                threshold: node
                    .config
                    .get("synonym_threshold")
                    .and_then(|v| v.as_f64())
                    .map(|v| v.clamp(0.0, 1.0) as f32)
                    .unwrap_or(defaults.threshold),
                max_neighbors: setting_usize(
                    node,
                    "synonym_max",
                    defaults.max_neighbors,
                    1,
                    2047,
                ),
                min_alnum: setting_usize(node, "synonym_min_alnum", defaults.min_alnum, 1, 10),
            },
        }
    }

    /// The document as TentaGraf takes it. The `ref_id` of every fragment must
    /// be the one the dense index keys it by - the graph would otherwise name
    /// passages no search returns.
    fn document(
        doc_id: &str,
        fragments: &[Value],
        embedding: EmbeddingIdentity,
        extract: bool,
    ) -> Result<DocumentInput> {
        let mut input = Vec::with_capacity(fragments.len());
        for (i, fragment) in fragments.iter().enumerate() {
            let bad = |what: &str| anyhow!("{NODE_TYPE}: fragment {i} {what}");
            let index = fragment
                .get("index")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| bad("has no index"))?;
            let ref_id = fragment
                .get("ref_id")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| bad("has no ref_id"))?;
            if ref_id != crate::services::vector::doc_vectors::ref_id_for(doc_id, index) {
                return Err(bad("does not belong to this document"));
            }
            let text = fragment
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| bad("has no text"))?
                .to_string();
            let embedding = fragment
                .get("embedding")
                .and_then(|v| v.as_array())
                .ok_or_else(|| bad("has no embedding"))?
                .iter()
                .map(|v| v.as_f64().map(|f| f as f32))
                .collect::<Option<Vec<f32>>>()
                .ok_or_else(|| bad("has a non-numeric embedding"))?;
            let openie = if extract {
                let openie = fragment.get("openie").ok_or_else(|| {
                    bad("has no OpenIE result - `tentagraf_openie` must come first")
                })?;
                FragmentOpenIe::Extracted {
                    extractor_id: openie
                        .get("extractor_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| bad("has no extractor id"))?
                        .to_string(),
                    extraction: parse_extraction(openie)
                        .ok_or_else(|| bad("has a malformed OpenIE result"))?,
                }
            } else {
                FragmentOpenIe::NotApplicable
            };
            input.push(FragmentInput {
                chunk_index: index as i64,
                ref_id,
                text,
                embedding,
                openie,
            });
        }
        Ok(DocumentInput {
            doc_id: doc_id.to_string(),
            embedding,
            fragments: input,
        })
    }
}

/// Whether `store` wrote fragments in this run. A build from fragments that
/// were already in the index comes without one.
fn dense_written(envelope: &FlowEnvelope) -> bool {
    match &envelope.payload {
        FlowValue::Json(payload) => payload
            .get("written")
            .and_then(|v| v.as_u64())
            .is_some_and(|n| n > 0),
        _ => false,
    }
}

fn parse_extraction(value: &Value) -> Option<Extraction> {
    Some(Extraction {
        state: OpenIeState::parse(value.get("state")?.as_str()?)?,
        entities: serde_json::from_value(value.get("entities")?.clone()).ok()?,
        triples: serde_json::from_value(value.get("triples")?.clone()).ok()?,
    })
}

impl Default for TentaGrafBuildNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for TentaGrafBuildNodeAdapter {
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
            .ok_or_else(|| anyhow!("{NODE_TYPE}: missing input edge"))?;
        let envelope = &input.envelope;
        let mut out = (**envelope).clone();
        let Some(source) = graph_source(ctx) else {
            return Ok(out);
        };
        if !tentagraf_enabled(node, envelope) {
            // `store` just wrote the document's fragments again without a
            // graph: a graph document left `ready` would describe the previous
            // text and keep the graph counted as complete. Only a document
            // that has a graph row is touched, so a source without a graph
            // gets no write.
            if dense_written(envelope) {
                let doc_id = document_id(source, node, envelope, NODE_TYPE)?;
                let withdrawn =
                    tentagraf::withdraw(&source.database()?, source.source_id(), &doc_id)
                        .await
                        .map_err(|e| anyhow!("TentaGraf: {e}"))?;
                if withdrawn {
                    out.meta
                        .insert("tentagraf_status".into(), json!("withdrawn"));
                }
            }
            return Ok(out);
        }

        let doc_id = document_id(source, node, envelope, NODE_TYPE)?;
        let alias = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_EMBEDDING_MODEL)
            .to_string();
        let document = Self::document(
            &doc_id,
            &fragments(envelope, NODE_TYPE)?,
            EmbeddingIdentity {
                target_model: target_model(&alias),
                alias: alias.clone(),
            },
            source.addon_ingest().is_none_or(|doc| doc.extract_graph()),
        )?;
        if let Some(doc) = source.addon_ingest() {
            anyhow::ensure!(
                document.embedding.target_model == doc.model,
                "different graph embedding model"
            );
        }
        let embedder = FlowEmbedder {
            node,
            ctx,
            model: source.addon_ingest().map_or(alias, |doc| doc.model.clone()),
            timeout: Duration::from_secs(setting_usize(
                node,
                "call_timeout_secs",
                DEFAULT_CALL_TIMEOUT_SECS,
                60,
                3600,
            ) as u64),
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let db = source.database()?;
        // Taken before any transaction: every writer of this store waits here,
        // never inside SQLite's lock.
        let gate = tentagraf::write_gate(source.source_id()).await;
        let settings = Self::settings(node);
        let report = match source.graph_reading() {
            Some(reading) => {
                crate::project_studio::tentagraf::build_stored(
                    reading, &gate, document, &embedder, &settings,
                )
                .await
            }
            None => tentagraf::build_document(&db, &gate, document, &embedder, &settings)
                .await
                .map_err(anyhow::Error::from),
        }
        .map_err(|e| anyhow!("TentaGraf: {e}"))?;
        if let Some(doc) = source.addon_ingest() {
            doc.cache.remember_graph(
                &*db.read()?,
                &format!("graph:{}", doc.model),
                doc.extract_graph(),
            )?;
        }
        drop(gate);

        out.meta.insert("tentagraf_status".into(), json!("ready"));
        for (key, value) in [
            ("tentagraf_entities_added", report.entities_added as i64),
            ("tentagraf_facts_added", report.facts_added as i64),
            ("tentagraf_synonyms_added", report.synonym_pairs as i64),
            ("tentagraf_graph_version", report.graph_version),
        ] {
            out.meta.insert(key.into(), json!(value));
        }
        Ok(out)
    }
}

/// The TentaGraf branch inside a real ingest flow: the executor, the `chunk`,
/// `embed_chunks` and `store` blocks writing a real zvec namespace, a project
/// registered with its own `project.db`, and a deterministic model behind the
/// `ChatModel` path the blocks take in production.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use anyhow::Result;
    use async_trait::async_trait;
    use futures::stream::BoxStream;

    use crate::db::DbPool;
    
    
    use crate::flow_engine::dispatchers::llm::{LlmDispatcher, LlmRequest, LlmResponse};
    use crate::flow_engine::envelope::{
        FinishReason, FlowEnvelope, FlowValue, LlmStreamChunk, TokenUsage,
    };
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::services::knowledge::{KnowledgeAccess, KnowledgeScope};

    const ORG: &str = "org-tentagraf";

    /// Answers OpenIE like a well-behaved model, from what the fragment says.
    /// `fail` turns every call into a backend error.
    struct ScriptedModel {
        calls: AtomicUsize,
        fail: bool,
    }

    impl ScriptedModel {
        fn new(fail: bool) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                fail,
            })
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl LlmDispatcher for ScriptedModel {
        async fn execute_chat(&self, req: LlmRequest) -> Result<LlmResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                anyhow::bail!("model backend refused the request");
            }
            let user = req
                .messages
                .last()
                .and_then(|m| m.text())
                .unwrap_or_default();
            // The retrieval filter keeps the candidate facts about employment.
            if let Some(listed) = user.split("Fakty kandydujące:\n").nth(1) {
                let candidates: serde_json::Value =
                    serde_json::from_str(listed).expect("filter candidates");
                let kept: Vec<serde_json::Value> = candidates["fact"]
                    .as_array()
                    .expect("fact list")
                    .iter()
                    .filter(|f| f[1].as_str().is_some_and(|p| p.contains("zatrudnia")))
                    .cloned()
                    .collect();
                return Ok(LlmResponse {
                    model: None,
                    audio: None,
                    content: serde_json::json!({ "fact": kept }).to_string(),
                    reasoning_content: None,
                    usage: TokenUsage::default(),
                    finish_reason: FinishReason::Stop,
                    tool_calls: Vec::new(),
                    tools_unavailable: false,
                });
            }
            let fragment = user.split("<<<FRAGMENT>>>").nth(1).unwrap_or_default();
            let triples_step = user.starts_with("Zamień fragment");
            let mut entities = Vec::new();
            let mut triples = Vec::new();
            if fragment.contains("Alfa") {
                entities.extend(["Alfa", "Jan Nowak", "Kraków"]);
                triples.push(["Alfa", "zatrudnia", "Jan Nowak"]);
                triples.push(["Alfa", "ma siedzibę w", "Kraków"]);
            }
            if fragment.contains("Beta") {
                entities.extend(["Jan Nowak", "Beta"]);
                triples.push(["Jan Nowak", "kieruje", "Beta"]);
            }
            let content = if triples_step {
                serde_json::json!({ "triples": triples }).to_string()
            } else {
                serde_json::json!({ "named_entities": entities }).to_string()
            };
            Ok(LlmResponse {
                model: None,
                audio: None,
                content,
                reasoning_content: None,
                usage: TokenUsage::default(),
                finish_reason: FinishReason::Stop,
                tool_calls: Vec::new(),
                tools_unavailable: false,
            })
        }

        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            unreachable!("TentaGraf calls the model with execute_chat only")
        }
    }

    struct Project {
        _root: tempfile::TempDir,
        id: String,
        pool: DbPool,
        scope: Arc<KnowledgeScope>,
    }

    /// A project in the registry with its own `project.db` and one source.
    fn project() -> Project {
        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let id = format!("tg-{}", uuid::Uuid::new_v4());
        let dir = root.path().join(&id);
        std::fs::create_dir_all(dir.join("files")).expect("project dir");
        crate::project_studio::repository::create_project(
            &id,
            ORG,
            &format!("Projekt {id}"),
            "",
            "knowledge",
            "[\"knowledge\"]",
            "tester",
            &dir.to_string_lossy(),
            "",
            None,
            false,
            false,
            false,
            &[],
        )
        .expect("registry row");
        let pool = crate::project_studio::project_db::open(&id).expect("project db");
        crate::project_studio::repository::create_source(
            &pool, "src-1", "document", "Umowy", "{}", "tester",
        )
        .expect("source");
        let scope = Arc::new(KnowledgeScope::for_test(
            &id,
            ORG,
            &dir,
            KnowledgeAccess::Write,
            None,
        ));
        Project {
            _root: root,
            id,
            pool,
            scope,
        }
    }

    fn add_file(project: &Project, path: &str) -> String {
        crate::project_studio::repository::upsert_source_file(
            &project.pool,
            "src-1",
            path,
            &format!("sha-{path}"),
            10,
            "text/plain",
        )
        .expect("file row")
    }

    fn count(pool: &DbPool, sql: &str) -> i64 {
        pool.read()
            .expect("read")
            .query_row(sql, [], |r| r.get(0))
            .expect("count")
    }

    #[tokio::test]
    async fn a_read_only_source_gets_no_graph() {
        use crate::flow_engine::node_adapter::NodeAdapter;
        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(false);
        let read = Arc::new(KnowledgeScope::for_test(
            &project.id,
            ORG,
            project.scope.data_home(),
            KnowledgeAccess::Read,
            None,
        ));
        let mut ctx = stub_ctx();
        ctx.knowledge = Some(read);
        ctx.llm = model.clone();
        let mut envelope = FlowEnvelope::empty();
        envelope.payload = FlowValue::Json(serde_json::json!({"fragments": [
            {"index": 0, "ref_id": crate::services::vector::doc_vectors::ref_id_for(&file, 0),
             "text": "Spółka Alfa zatrudnia Jana Nowaka.", "embedding": [0.1, 0.2]}
        ]}));
        let node = crate::flow_engine::types::FlowNode {
            id: "o".into(),
            node_type: super::super::tentagraf_openie::NODE_TYPE.into(),
            config: serde_json::json!({}),
            position: None,
            label: None,
            region: None,
        };
        let input = crate::flow_engine::envelope::NodeInput {
            from_node_id: "store".into(),
            from_port: "full".into(),
            envelope: Arc::new(envelope),
        };
        super::super::TentaGrafOpenIeNodeAdapter::new()
            .execute(&node, &[input], &ctx)
            .await
            .expect("passes through");
        assert_eq!(model.calls(), 0);
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_openie_cache"), 0);
    }

}
