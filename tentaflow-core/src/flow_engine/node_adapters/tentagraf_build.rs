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
    document_id, fragments, target_model, tentagraf_enabled, writable_source,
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
        let n = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
            provenance: self.ctx.provenance(),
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
            let openie = fragment
                .get("openie")
                .ok_or_else(|| bad("has no OpenIE result - `tentagraf_openie` must come first"))?;
            input.push(FragmentInput {
                chunk_index: index as i64,
                ref_id,
                text,
                embedding,
                openie: FragmentOpenIe::Extracted {
                    extractor_id: openie
                        .get("extractor_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| bad("has no extractor id"))?
                        .to_string(),
                    extraction: parse_extraction(openie).ok_or_else(|| bad("has a malformed OpenIE result"))?,
                },
            });
        }
        Ok(DocumentInput {
            doc_id: doc_id.to_string(),
            embedding,
            fragments: input,
        })
    }
}

/// Whether `store` wrote fragments in this run (a verification that found the
/// stored document current writes none).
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
        let Some(source) = writable_source(ctx) else {
            return Ok(out);
        };
        if !tentagraf_enabled(node, envelope) {
            // `store` just wrote the document's fragments again without a
            // graph: a graph document left `ready` would describe the previous
            // text and keep the graph counted as complete. Only a document
            // that has a graph row is touched, so a source without a graph
            // gets no write.
            if dense_written(envelope) {
                let doc_id = document_id(node, envelope, NODE_TYPE)?;
                source.require_write(NODE_TYPE)?;
                let withdrawn = tentagraf::withdraw(&source.database()?, source.source_id(), &doc_id)
                    .await
                    .map_err(|e| anyhow!("TentaGraf: {e}"))?;
                if withdrawn {
                    out.meta.insert("tentagraf_status".into(), json!("withdrawn"));
                }
            }
            return Ok(out);
        }
        source.require_write(NODE_TYPE)?;

        let doc_id = document_id(node, envelope, NODE_TYPE)?;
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
        )?;
        let embedder = FlowEmbedder {
            node,
            ctx,
            model: alias,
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
        let report = tentagraf::build_document(&db, &gate, document, &embedder, &Self::settings(node))
            .await
            .map_err(|e| anyhow!("TentaGraf: {e}"))?;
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
    use crate::flow_engine::cache::CompiledFlow;
    use crate::flow_engine::dispatchers::embeddings::{
        EmbeddingsDispatcher, EmbeddingsRequest, EmbeddingsResponse,
    };
    use crate::flow_engine::dispatchers::llm::{LlmDispatcher, LlmRequest, LlmResponse};
    use crate::flow_engine::envelope::{
        FinishReason, FlowEnvelope, FlowExecutionOutcome, FlowValue, LlmStreamChunk, TokenUsage,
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
            })
        }

        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            unreachable!("TentaGraf calls the model with execute_chat only")
        }
    }

    /// Deterministic 8-dimensional vector from the bytes of the text.
    fn hash_vector(text: &str) -> Vec<f32> {
        let mut v = vec![0.05_f32; 8];
        for (i, b) in text.bytes().enumerate() {
            v[(i + b as usize) % 8] += (b % 17) as f32 / 17.0;
        }
        v
    }

    /// Embeds every text with [`hash_vector`].
    struct HashEmbeddings;

    #[async_trait]
    impl EmbeddingsDispatcher for HashEmbeddings {
        async fn embed(&self, req: EmbeddingsRequest) -> Result<EmbeddingsResponse> {
            let vectors = req.inputs.iter().map(|text| hash_vector(text)).collect();
            Ok(EmbeddingsResponse {
                vectors,
                usage: TokenUsage::default(),
            })
        }
    }

    /// A core database of the test's own for the run's execution record. The
    /// blocks get their steps from the factory configuration (no agent named),
    /// so nothing depends on which test set the process-wide pool first.
    fn core_db() -> DbPool {
        let pool = crate::db::init(std::path::Path::new(":memory:")).expect("core db");
        pool.write()
            .expect("core write")
            .execute(
                "INSERT OR IGNORE INTO flows (id, name, flow_json, status, is_default) \
                 VALUES ('tentagraf-test', 'tentagraf test', '{}', 'active', 0)",
                [],
            )
            .expect("flow row");
        pool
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

    const DOCUMENT: &str = "# Umowa o pracę\n\n§ 1\n\nSpółka Alfa zatrudnia Jana Nowaka w Krakowie od pierwszego dnia miesiąca.\n\n§ 2\n\nJan Nowak kieruje działem Beta i odpowiada za jego budżet.";

    /// The platform ingest flow from `trigger` to `store` plus the TentaGraf
    /// branch, with the configuration the factory flow gives them.
    fn compiled() -> (Arc<CompiledFlow>, Arc<crate::flow_engine::node_adapter::AdapterRegistry>) {
        let factory: serde_json::Value =
            serde_json::from_str(include_str!("../../../flows/rag/ingest.flow.json"))
                .expect("factory ingest flow");
        let config = |id: &str| {
            let mut config = factory["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["id"] == id)
                .map(|n| n["config"].clone())
                .unwrap();
            // The factory steps instead of the seeded agents: the same prompts
            // and examples, without a row in the process-wide core database.
            for key in ["ner_agent_id", "triple_agent_id"] {
                if config.get(key).is_some() {
                    config[key] = serde_json::json!("");
                }
            }
            config
        };
        let flow = serde_json::json!({
            "nodes": [
                {"id": "trigger", "type": "trigger", "config": {}},
                {"id": "chunk", "type": "chunk", "config": config("chunk")},
                {"id": "embed", "type": "embed_chunks", "config": config("embed")},
                {"id": "store", "type": "store", "config": config("store")},
                {"id": "result", "type": "flow_result", "config": {}},
                {"id": "tentagraf_openie", "type": "tentagraf_openie", "config": config("tentagraf_openie")},
                {"id": "tentagraf_build", "type": "tentagraf_build", "config": config("tentagraf_build")}
            ],
            "edges": [
                {"from": "trigger", "to": "chunk", "from_port": "text", "to_port": "in"},
                {"from": "chunk", "to": "embed", "from_port": "full", "to_port": "in"},
                {"from": "embed", "to": "store", "from_port": "full", "to_port": "in"},
                {"from": "store", "to": "result", "from_port": "full", "to_port": "in"},
                {"from": "store", "to": "tentagraf_openie", "from_port": "full", "to_port": "in"},
                {"from": "tentagraf_openie", "to": "tentagraf_build", "from_port": "full", "to_port": "in"}
            ]
        });
        let registry = Arc::new(crate::flow_engine::dispatcher::build_registry_for_test());
        let compiled =
            CompiledFlow::from_json("tentagraf-test", &flow.to_string(), &registry).expect("compile");
        (Arc::new(compiled), registry)
    }

    async fn ingest(
        project: &Project,
        file_id: &str,
        model: &Arc<ScriptedModel>,
        meta: &[(&str, serde_json::Value)],
        vectors: Arc<crate::services::vector::NamespaceManager>,
    ) -> FlowExecutionOutcome {
        ingest_text(project, file_id, DOCUMENT, model, meta, vectors).await
    }

    async fn ingest_text(
        project: &Project,
        file_id: &str,
        text: &str,
        model: &Arc<ScriptedModel>,
        meta: &[(&str, serde_json::Value)],
        vectors: Arc<crate::services::vector::NamespaceManager>,
    ) -> FlowExecutionOutcome {
        let db = core_db();
        let (compiled, registry) = compiled();
        let mut initial = FlowEnvelope::empty();
        initial.payload = FlowValue::Text(text.to_string());
        initial.meta.insert("doc_id".into(), serde_json::json!(file_id));
        initial.meta.insert("source_id".into(), serde_json::json!("src-1"));
        initial.meta.insert("path".into(), serde_json::json!("umowa.md"));
        for (key, value) in meta {
            initial.meta.insert((*key).into(), value.clone());
        }
        let mut ctx = stub_ctx();
        ctx.knowledge = Some(project.scope.clone());
        ctx.org_id = Some(ORG.to_string());
        ctx.llm = model.clone();
        ctx.embeddings = Arc::new(HashEmbeddings);
        ctx.vectors = vectors;
        crate::flow_engine::executor::execute_blocking(db, compiled, initial, ctx, registry)
            .await
            .expect("flow ran")
    }

    fn count(pool: &DbPool, sql: &str) -> i64 {
        pool.read()
            .expect("read")
            .query_row(sql, [], |r| r.get(0))
            .expect("count")
    }

    fn stored_vectors(
        vectors: &crate::services::vector::NamespaceManager,
        project: &Project,
    ) -> u64 {
        vectors
            .get(ORG, project.scope.vector_scope(), "passages")
            .map(|backend| backend.count())
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn the_ingest_flow_builds_the_graph_of_the_stored_fragments() {
        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(false);
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();

        let outcome = ingest(&project, &file, &model, &[], vectors.clone()).await;
        assert_eq!(outcome.error, None, "trace: {:?}", outcome.trace);
        let response =
            crate::services::runtime::executor::flow_outcome_to_ingest_response(outcome)
                .expect("an indexed document");
        assert_eq!(response.tentagraf_error, None);
        let fragments = response.chunks as i64;
        assert!(fragments >= 1);
        assert_eq!(stored_vectors(&vectors, &project) as i64, fragments);

        // Every stored fragment is a passage under the same key as its vector.
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_passages"), fragments);
        let keys: Vec<i64> = project
            .pool
            .read()
            .unwrap()
            .prepare("SELECT passage_id FROM tg_passages ORDER BY chunk_index")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(
                crate::services::tentagraf::normalize::ref_id_of(*key),
                crate::services::vector::doc_vectors::ref_id_for(&file, index as u64)
            );
        }
        assert_eq!(
            count(&project.pool, &format!("SELECT COUNT(*) FROM tg_documents WHERE doc_id = '{file}' AND status = 'ready'")),
            1
        );
        let norms: Vec<String> = project
            .pool
            .read()
            .unwrap()
            .prepare("SELECT norm FROM tg_entities ORDER BY norm")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(norms, vec!["alfa", "beta", "jan nowak", "kraków"]);
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_facts"), 3);
        // Two calls per fragment: entities, then the triples between them.
        assert_eq!(model.calls() as i64, 2 * fragments);

        // An unchanged document again: the extraction comes from the cache.
        let before = model.calls();
        let again = ingest(&project, &file, &model, &[], vectors.clone()).await;
        assert_eq!(again.error, None);
        assert_eq!(model.calls(), before, "a re-ingest of unchanged text calls no model");
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_facts"), 3);

        // Deleting the file takes its whole graph contribution in one commit.
        let gate = crate::services::tentagraf::write_gate(&project.id).await;
        crate::project_studio::repository::delete_source_file_row(&project.pool, &gate, &file)
            .expect("file deleted");
        drop(gate);
        for table in ["tg_documents", "tg_passages", "tg_entities", "tg_facts", "tg_openie_cache"] {
            assert_eq!(
                count(&project.pool, &format!("SELECT COUNT(*) FROM {table}")),
                0,
                "{table} keeps nothing of a deleted file"
            );
        }
    }

    #[tokio::test]
    async fn switched_off_tentagraf_calls_no_model_and_writes_no_graph() {
        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(false);
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();

        let outcome = ingest(
            &project,
            &file,
            &model,
            &[(super::super::tentagraf_openie::META_TENTAGRAF_ENABLED, serde_json::json!(false))],
            vectors.clone(),
        )
        .await;
        assert_eq!(outcome.error, None);
        assert_eq!(model.calls(), 0, "a switched-off TentaGraf spends nothing");
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_documents"), 0);
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_openie_cache"), 0);
        assert!(stored_vectors(&vectors, &project) > 0, "the dense index is written");
    }

    #[tokio::test]
    async fn a_graph_failure_leaves_the_dense_and_word_index_searchable() {
        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(true);
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();

        let outcome = ingest(&project, &file, &model, &[], vectors.clone()).await;
        assert!(outcome.error.is_some(), "the TentaGraf block failed");
        let response =
            crate::services::runtime::executor::flow_outcome_to_ingest_response(outcome)
                .expect("the document itself is stored");
        let error = response.tentagraf_error.expect("the graph failure is reported");
        assert!(error.contains("TentaGraf"), "{error}");
        assert_eq!(stored_vectors(&vectors, &project), response.chunks as u64);
        assert_eq!(
            vectors
                .stores_sparse(ORG, project.scope.vector_scope(), "passages")
                .expect("namespace"),
            Some(true),
            "the word index is written with the vectors"
        );

        // The job records the failure next to the ready file: no partial graph.
        crate::project_studio::tentagraf::mark_file_failed(&project.pool, &project.id, &file, &error)
            .await
            .expect("failure recorded");
        assert_eq!(
            count(&project.pool, &format!("SELECT COUNT(*) FROM tg_documents WHERE doc_id = '{file}' AND status = 'failed'")),
            1
        );
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_passages"), 0);
        assert_eq!(stored_vectors(&vectors, &project), response.chunks as u64);
    }

    #[tokio::test]
    async fn a_read_only_source_gets_no_graph() {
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
        use crate::flow_engine::node_adapter::NodeAdapter;
        super::super::TentaGrafOpenIeNodeAdapter::new()
            .execute(&node, &[input], &ctx)
            .await
            .expect("passes through");
        assert_eq!(model.calls(), 0);
        assert_eq!(count(&project.pool, "SELECT COUNT(*) FROM tg_openie_cache"), 0);
    }

    /// The `vector` block of the search flow asking "Kogo zatrudnia spółka
    /// Alfa?" over the project's index, with the project's TentaGraf switch
    /// as given. The question carries the model stamp the `embeddings` block
    /// puts beside it.
    async fn search_flow_block(
        project: &Project,
        model: &Arc<ScriptedModel>,
        vectors: &Arc<crate::services::vector::NamespaceManager>,
        switch: bool,
    ) -> Result<FlowEnvelope> {
        use crate::flow_engine::node_adapter::NodeAdapter;
        use crate::flow_engine::node_adapters::vector::VectorNodeAdapter;

        let question = "Kogo zatrudnia spółka Alfa?";
        let scope = KnowledgeScope::for_test(
            &project.id,
            ORG,
            project.scope.data_home(),
            KnowledgeAccess::Read,
            None,
        )
        .with_tentagraf_search(switch);
        let mut ctx = stub_ctx();
        ctx.knowledge = Some(Arc::new(scope));
        ctx.org_id = Some(ORG.to_string());
        ctx.llm = model.clone();
        ctx.vectors = vectors.clone();
        let mut envelope = FlowEnvelope::empty();
        envelope.payload = FlowValue::Embedding(hash_vector(question));
        envelope
            .meta
            .insert("rag_query_text".into(), serde_json::json!(question));
        envelope.meta.insert(
            crate::flow_engine::node_adapters::embeddings::META_QUERY_EMBEDDING_MODEL.into(),
            serde_json::json!(super::target_model(super::DEFAULT_EMBEDDING_MODEL)),
        );
        let node = crate::flow_engine::types::FlowNode {
            id: "retrieve".into(),
            node_type: "vector".into(),
            config: serde_json::json!({
                "op": "search", "namespace": "passages", "top_k": 10, "lexical": true,
                "tentagraf": true, "tentagraf_weight": 0.5,
                "output_fields": ["text", "doc_id", "chunk_index"]
            }),
            position: None,
            label: None,
            region: None,
        };
        let input = crate::flow_engine::envelope::NodeInput {
            from_node_id: "embed".into(),
            from_port: "full".into(),
            envelope: Arc::new(envelope),
        };
        VectorNodeAdapter::new().execute(&node, &[input], &ctx).await
    }

    /// A file indexed with its graph, then changed and indexed again with the
    /// graph switched off: the graph row of the old text is withdrawn, so the
    /// graph is no longer complete and a search with TentaGraf leaves it out
    /// instead of ranking passages built from text the index no longer holds.
    #[tokio::test]
    async fn a_reingest_without_the_graph_withdraws_the_stale_graph() {
        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(false);
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();
        let outcome = ingest(&project, &file, &model, &[], vectors.clone()).await;
        assert_eq!(outcome.error, None, "trace: {:?}", outcome.trace);
        // The ingest job marks an indexed file ready; coverage counts only those.
        project
            .pool
            .write()
            .unwrap()
            .execute(
                "UPDATE source_files SET status = 'ready' WHERE file_id = ?1",
                [&file],
            )
            .unwrap();
        let status = |project: &Project| {
            crate::services::tentagraf::status(&project.pool.read().unwrap()).unwrap()
        };
        assert_eq!(status(&project).state, crate::services::tentagraf::GraphState::Ready);
        let cached = count(&project.pool, "SELECT COUNT(*) FROM tg_openie_cache");
        assert!(cached > 0);

        let calls = model.calls();
        let changed = "# Umowa zmieniona\n\n§ 1\n\nSpółka Alfa zatrudnia Jana Nowaka w Gdańsku.";
        let outcome = ingest_text(
            &project,
            &file,
            changed,
            &model,
            &[(super::super::tentagraf_openie::META_TENTAGRAF_ENABLED, serde_json::json!(false))],
            vectors.clone(),
        )
        .await;
        assert_eq!(outcome.error, None, "trace: {:?}", outcome.trace);
        assert_eq!(model.calls(), calls, "the switched-off graph calls no model");

        let after = status(&project);
        assert_eq!(after.state, crate::services::tentagraf::GraphState::Incomplete);
        assert_eq!(after.files_without_graph, 1);
        assert_eq!((after.documents_ready, after.passages, after.facts), (0, 0, 0));
        assert_eq!(
            count(&project.pool, "SELECT COUNT(*) FROM tg_openie_cache"),
            cached,
            "the extractions stay for the next build"
        );

        let searched = search_flow_block(&project, &model, &vectors, true)
            .await
            .expect("the search runs without the graph");
        assert_eq!(searched.meta["tentagraf_skipped"], "incomplete");
        assert_eq!(model.calls(), calls, "no filter call for a skipped graph");
        let FlowValue::Json(payload) = &searched.payload else {
            panic!("search hits");
        };
        assert!(!payload["hits"].as_array().expect("hits").is_empty(), "dense and words answer");
    }

    /// A question whose vector carries no model stamp is not compared with the
    /// graph: equal dimensions do not prove one embedding space.
    #[tokio::test]
    async fn a_question_of_unknown_embedding_model_skips_the_graph() {
        use crate::flow_engine::node_adapter::NodeAdapter;
        use crate::flow_engine::node_adapters::vector::VectorNodeAdapter;

        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(false);
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();
        let outcome = ingest(&project, &file, &model, &[], vectors.clone()).await;
        assert_eq!(outcome.error, None, "trace: {:?}", outcome.trace);

        let calls = model.calls();
        let scope = KnowledgeScope::for_test(
            &project.id,
            ORG,
            project.scope.data_home(),
            KnowledgeAccess::Read,
            None,
        )
        .with_tentagraf_search(true);
        let mut ctx = stub_ctx();
        ctx.knowledge = Some(Arc::new(scope));
        ctx.org_id = Some(ORG.to_string());
        ctx.llm = model.clone();
        ctx.vectors = vectors.clone();
        for stamp in [None, Some("another-embedder")] {
            let question = "Kogo zatrudnia spółka Alfa?";
            let mut envelope = FlowEnvelope::empty();
            envelope.payload = FlowValue::Embedding(hash_vector(question));
            envelope
                .meta
                .insert("rag_query_text".into(), serde_json::json!(question));
            if let Some(stamp) = stamp {
                envelope.meta.insert(
                    crate::flow_engine::node_adapters::embeddings::META_QUERY_EMBEDDING_MODEL
                        .into(),
                    serde_json::json!(stamp),
                );
            }
            let node = crate::flow_engine::types::FlowNode {
                id: "retrieve".into(),
                node_type: "vector".into(),
                config: serde_json::json!({
                    "op": "search", "namespace": "passages", "top_k": 10,
                    "tentagraf": true, "output_fields": ["text"]
                }),
                position: None,
                label: None,
                region: None,
            };
            let input = crate::flow_engine::envelope::NodeInput {
                from_node_id: "embed".into(),
                from_port: "full".into(),
                envelope: Arc::new(envelope),
            };
            let out = VectorNodeAdapter::new()
                .execute(&node, &[input], &ctx)
                .await
                .expect("search");
            assert_eq!(out.meta["tentagraf_skipped"], "embedding_mismatch", "{stamp:?}");
        }
        assert_eq!(model.calls(), calls, "no filter call");
    }

    /// The `vector` block of the search flow over a real project.db and zvec
    /// index: the project's switch ON adds the TentaGraf list to the fusion
    /// (one filter call); OFF reads no `tg_*` table at all - the search still
    /// works with every TentaGraf table dropped.
    #[tokio::test]
    async fn the_project_switch_adds_the_graph_list_and_off_reads_no_graph() {
        let project = project();
        let file = add_file(&project, "umowa.md");
        let model = ScriptedModel::new(false);
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();
        let outcome = ingest(&project, &file, &model, &[], vectors.clone()).await;
        assert_eq!(outcome.error, None, "trace: {:?}", outcome.trace);
        assert_eq!(
            crate::services::tentagraf::status(&project.pool.read().unwrap())
                .unwrap()
                .state,
            crate::services::tentagraf::GraphState::Ready
        );

        let search = |switch: bool| search_flow_block(&project, &model, &vectors, switch);

        let calls = model.calls();
        let on = search(true).await.expect("search with the graph");
        assert_eq!(model.calls(), calls + 1, "one filter call");
        assert_eq!(on.meta.get("tentagraf_skipped"), None);
        assert_eq!(on.meta["tentagraf_facts"], 1, "the employment fact was kept");
        let graph_passages = on.meta["tentagraf_passages"].as_u64().expect("graph list size");
        assert!(graph_passages >= 1, "the graph list joined the fusion");
        assert_eq!(
            on.meta["tentagraf_passages_missing"], 0,
            "every passage the graph ranked is in the index"
        );
        let FlowValue::Json(on_payload) = &on.payload else {
            panic!("search hits");
        };
        let on_hits = on_payload["hits"].as_array().expect("hits");
        assert!(!on_hits.is_empty());
        assert!(
            on_hits.iter().all(|h| h["fields"]["text"].is_string()),
            "a graph passage carries the fields of the vector index"
        );
        // The hits the graph ranked carry their place in its list, 1-based and
        // distinct, so the reranker can reserve slots for the best of them.
        let mut ranks: Vec<u64> = on_hits
            .iter()
            .filter_map(|h| h.get(crate::flow_engine::node_adapters::vector::HIT_GRAPH_RANK))
            .map(|r| r.as_u64().expect("a rank is a number"))
            .collect();
        ranks.sort_unstable();
        assert!(ranks.first() == Some(&1), "the graph's best passage is marked: {ranks:?}");
        assert!(ranks.len() as u64 <= graph_passages);
        assert!(ranks.windows(2).all(|w| w[0] < w[1]), "{ranks:?}");

        let off = search(false).await.expect("search without the graph");
        assert_eq!(model.calls(), calls + 1, "no filter call with the switch off");
        for key in ["tentagraf_skipped", "tentagraf_facts", "tentagraf_passages", "tentagraf_candidates"] {
            assert!(!off.meta.contains_key(key), "{key} without the graph");
        }
        let FlowValue::Json(off_payload) = &off.payload else {
            panic!("search hits");
        };
        assert!(
            off_payload["hits"]
                .as_array()
                .expect("hits")
                .iter()
                .all(|h| h.get(crate::flow_engine::node_adapters::vector::HIT_GRAPH_RANK).is_none()),
            "no graph rank without the graph"
        );
        assert_ne!(
            off.payload, on.payload,
            "the graph list changes the fused scores"
        );

        // Without any TentaGraf table the switched-off search is unchanged,
        // while the switched-on one hits the missing tables (and goes on
        // without the graph): proof that OFF reads none.
        {
            let conn = project.pool.write().unwrap();
            conn.execute_batch(
                "PRAGMA foreign_keys=OFF; \
                 DROP TABLE tg_synonyms; DROP TABLE tg_passage_entities; \
                 DROP TABLE tg_fact_passages; DROP TABLE tg_facts; DROP TABLE tg_entities; \
                 DROP TABLE tg_passages; DROP TABLE tg_documents; DROP TABLE tg_openie_cache; \
                 DROP TABLE tg_meta; PRAGMA foreign_keys=ON;",
            )
            .unwrap();
        }
        let off_again = search(false).await.expect("no graph table is read");
        assert_eq!(off_again.payload, off.payload);
        let on_again = search(true).await.expect("a graph failure does not fail the search");
        assert_eq!(on_again.meta["tentagraf_skipped"], "error", "the switched-on search reads the graph");
        assert_eq!(on_again.payload, off.payload, "without the graph: dense and words only");
    }
}
