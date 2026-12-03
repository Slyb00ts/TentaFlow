// ===== File: project_studio/tentagraf.rs - a project's TentaGraf outside the ingest flow =====
//
// The ingest flow builds TentaGraf with its own blocks. Three things a project
// does with its graph run without a flow and live here:
//   - the native ingest path (source code, web pages) writes the passages of
//     the fragments it stored, so every fragment of the dense index is a graph
//     node: code as isolated passages without extraction, a page with full
//     entity and triple extraction;
//   - a file whose graph could not be built is recorded as failed next to its
//     ready status, and a deleted file takes its graph contribution with it,
//     in one transaction of `project.db`;
//   - recomputing the graph's vectors after the embedding model changed.
// The model calls go through the platform router with the same aliases,
// agents and per-call deadline as the flow blocks.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use super::ingest::{embed_texts, EMBEDDINGS_ALIAS};
use crate::api::openai::types::{ChatCompletionRequest, Message, MessageContent};
use crate::db::DbPool;
use crate::flow_engine::node_adapters::tentagraf_openie::{
    extractor, pick_model, target_model, DEFAULT_CALL_TIMEOUT_SECS,
};
use crate::flow_engine::node_adapters::BlockAgent;
use crate::routing::router::Router;
use crate::services::tentagraf::openie::{self, OpenIeSettings};
use crate::services::tentagraf::{
    self, BuildReport, BuildSettings, ChatModel, ChatReply, ChatRequest, ChatRole,
    DocumentInput, EmbeddingIdentity, FragmentInput, FragmentOpenIe, OpenIeStep, TextEmbedder,
    WriteGate,
};

/// Deadline of one model or embedding call made outside a flow.
const CALL_TIMEOUT: Duration = Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS as u64);

/// The embedding space of every project graph: the alias the dense index uses.
pub fn embedding_identity() -> EmbeddingIdentity {
    EmbeddingIdentity {
        alias: EMBEDDINGS_ALIAS.to_string(),
        target_model: target_model(EMBEDDINGS_ALIAS),
    }
}

/// The platform embeddings model behind [`EMBEDDINGS_ALIAS`].
pub struct RouterEmbedder {
    pub router: Arc<Router>,
}

#[async_trait]
impl TextEmbedder for RouterEmbedder {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        tokio::time::timeout(CALL_TIMEOUT, embed_texts(&self.router, texts.to_vec()))
            .await
            .map_err(|_| anyhow!("embeddings call exceeded {} s", CALL_TIMEOUT.as_secs()))?
    }
}

/// The platform chat models of the two OpenIE steps.
pub struct RouterChatModel {
    router: Arc<Router>,
    org_id: String,
    ner_model: String,
    triple_model: String,
}

#[async_trait]
impl ChatModel for RouterChatModel {
    async fn chat(&self, request: ChatRequest<'_>) -> Result<ChatReply> {
        let executor = self
            .router
            .executor()
            .ok_or_else(|| anyhow!("model runtime executor not available"))?;
        let model = match request.step {
            OpenIeStep::Ner => &self.ner_model,
            OpenIeStep::Triples => &self.triple_model,
        };
        let messages = request
            .turns
            .iter()
            .map(|turn| Message {
                role: match turn.role {
                    ChatRole::System => "system",
                    ChatRole::User => "user",
                    ChatRole::Assistant => "assistant",
                }
                .to_string(),
                content: Some(MessageContent::Text(turn.content.clone())),
                ..Default::default()
            })
            .collect();
        let completion = ChatCompletionRequest {
            reasoning_effort: None,
            modalities: None,
            audio: None,
            model: model.clone(),
            messages,
            temperature: request.prompt.temperature,
            max_tokens: request.prompt.max_tokens,
            top_p: None,
            n: None,
            stream: false,
            stream_options: None,
            stop: None,
            presence_penalty: None,
            frequency_penalty: None,
            user: None,
            tools: None,
            tool_choice: None,
            response_format: None,
            memory_options: None,
            audio_input: None,
            extra: Default::default(),
        };
        let mut rctx = crate::services::runtime::context::ExecutionContext::new(
            None,
            crate::flow_engine::dispatcher::FlowOrigin::Project,
            crate::flow_engine::dispatcher::FlowActor::system_component("project_studio"),
        );
        rctx.org_id = Some(self.org_id.clone());
        // A timeout or a failure of this one call costs only its fragment;
        // an outage, or a timeout spent waiting for the engine to take the
        // call, stays an error the ingest waits for. A call here has no
        // run deadline or cancellation of its own (a job stops between files),
        // so no failure is the run's.
        let turn = crate::inference::call_turn::CallTurn::new();
        let response = tokio::time::timeout(
            CALL_TIMEOUT,
            crate::inference::call_turn::scope(
                turn.clone(),
                crate::routing::direct_run::execute_chat_recorded(
                    &executor,
                    completion,
                    &mut rctx,
                    self.router.db.as_ref(),
                    None,
                ),
            ),
        )
        .await
        .map_err(|_| {
            crate::flow_engine::node_adapters::model_call::call_timeout_error(
                "TentaGraf",
                CALL_TIMEOUT,
                &turn,
            )
        })
        .and_then(|result| result.map_err(|e| anyhow!("TentaGraf model ({model}): {e}")))
        .map_err(|e| tentagraf::fragment_call_error(e, false))?;
        let truncated = response
            .choices
            .first()
            .and_then(|c| c.finish_reason.as_deref())
            == Some("length");
        Ok(ChatReply {
            text: crate::routing::extract_response_text(&response),
            truncated,
        })
    }
}

/// The agent behind `id` as an OpenIE step configuration.
fn agent(core_db: &DbPool, id: &str) -> Result<BlockAgent> {
    let row = crate::db::repository::get_agent(core_db, id)?
        .ok_or_else(|| anyhow!("TentaGraf: agent '{id}' not found"))?;
    if !row.is_enabled {
        return Err(anyhow!("TentaGraf: agent '{}' is disabled", row.name));
    }
    Ok(BlockAgent::from_row(&row))
}

/// One stored fragment of the native path.
pub struct NativeFragment<'a> {
    pub index: u64,
    pub text: &'a str,
    pub vector: &'a [f32],
}

/// How the native path reads a document into the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeKind {
    /// Source code: passages without extraction. Triples of code are not facts
    /// of an entity graph, but the passage must exist for the dense seed.
    Code,
    /// A web page: full entity and triple extraction, as a document.
    Page,
}

/// Writes the graph contribution of a file the native path just stored.
#[allow(clippy::too_many_arguments)]
pub async fn build_native(
    core_db: &DbPool,
    router: &Arc<Router>,
    project_pool: &DbPool,
    org_id: &str,
    project_id: &str,
    model_hint: Option<&str>,
    file_id: &str,
    kind: NativeKind,
    fragments: &[NativeFragment<'_>],
) -> Result<BuildReport> {
    let openie = match kind {
        NativeKind::Code => fragments
            .iter()
            .map(|_| FragmentOpenIe::NotApplicable)
            .collect::<Vec<_>>(),
        NativeKind::Page => {
            let ner_agent = agent(core_db, crate::db::seed::TENTAGRAF_ENTITY_AGENT_ID)?;
            let triple_agent = agent(core_db, crate::db::seed::TENTAGRAF_TRIPLE_AGENT_ID)?;
            let ner_model = pick_model(None, &ner_agent, model_hint, None);
            let triple_model = pick_model(None, &triple_agent, model_hint, None);
            let extractor = extractor(&ner_agent, &ner_model, &triple_agent, &triple_model);
            let model = RouterChatModel {
                router: router.clone(),
                org_id: org_id.to_string(),
                ner_model,
                triple_model,
            };
            let texts: Vec<String> = fragments.iter().map(|f| f.text.to_string()).collect();
            let outcome = openie::extract(
                project_pool,
                &model,
                &extractor,
                file_id,
                &texts,
                &OpenIeSettings::default(),
            )
            .await?;
            outcome
                .fragments
                .into_iter()
                .map(|extraction| FragmentOpenIe::Extracted {
                    extractor_id: outcome.extractor_id.clone(),
                    extraction,
                })
                .collect()
        }
    };
    let document = DocumentInput {
        doc_id: file_id.to_string(),
        embedding: embedding_identity(),
        fragments: fragments
            .iter()
            .zip(openie)
            .map(|(fragment, openie)| FragmentInput {
                chunk_index: fragment.index as i64,
                ref_id: crate::services::vector::doc_vectors::ref_id_for(file_id, fragment.index),
                text: fragment.text.to_string(),
                embedding: fragment.vector.to_vec(),
                openie,
            })
            .collect(),
    };
    let embedder = RouterEmbedder {
        router: router.clone(),
    };
    let gate = tentagraf::write_gate(project_id).await;
    Ok(tentagraf::build_document(
        project_pool,
        &gate,
        document,
        &embedder,
        &BuildSettings::default(),
    )
    .await?)
}

/// Records that the graph of `file_id` could not be built. The file stays
/// ready and searchable by its dense and word index; only its graph is gone.
pub async fn mark_file_failed(
    project_pool: &DbPool,
    project_id: &str,
    file_id: &str,
    error: &str,
) -> Result<()> {
    let gate = tentagraf::write_gate(project_id).await;
    let mut conn = project_pool
        .write()
        .map_err(|e| anyhow!("project db write: {e}"))?;
    let tx = conn.transaction()?;
    tentagraf::mark_failed(&tx, &gate, file_id, error)?;
    tx.commit()?;
    Ok(())
}

/// Removes the graph contribution of `file_ids` inside the caller's
/// transaction, BEFORE their `source_files` rows are deleted in the same
/// transaction (the cascade would hide which facts, entities and cached texts
/// were theirs). The gate must be held by the caller - taken before the
/// transaction was opened.
pub fn forget_files(
    tx: &rusqlite::Transaction<'_>,
    gate: &WriteGate,
    file_ids: &[String],
) -> Result<()> {
    for file_id in file_ids {
        tentagraf::delete_document(tx, gate, file_id)?;
    }
    Ok(())
}

/// Removes, inside the caller's transaction, everything the graph kept for
/// files whose `source_files` rows that transaction already deleted (a whole
/// source). The gate must be held by the caller.
pub fn forget_deleted_files(tx: &rusqlite::Transaction<'_>, gate: &WriteGate) -> Result<()> {
    tentagraf::sweep(tx, gate)?;
    Ok(())
}

/// Takes the graph of `file_id` out after its fragments were written again
/// without a successful graph build, so the file counts as a missing graph
/// instead of a ready one describing its previous text. Errors are logged:
/// the file itself is indexed, and the graph only stays stale until the next
/// build of missing graphs.
pub async fn withdraw_stale_graph(project_pool: &DbPool, project_id: &str, file_id: &str) {
    if let Err(e) = tentagraf::withdraw(project_pool, project_id, file_id).await {
        tracing::warn!(project_id = %project_id, error = %e, "TentaGraf of a rewritten file not withdrawn");
    }
}

/// Which files a build covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildScope {
    /// Ready files without a ready graph (never built, failed, or indexed
    /// while TentaGraf was off).
    Missing,
    /// Ready files whose graph build failed.
    Failed,
    /// Every ready file.
    All,
}

impl BuildScope {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "missing" => Some(Self::Missing),
            "failed" => Some(Self::Failed),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    fn filter(self) -> &'static str {
        match self {
            Self::Missing => {
                "NOT EXISTS (SELECT 1 FROM tg_documents d WHERE d.doc_id = f.file_id \
                 AND d.status = 'ready')"
            }
            Self::Failed => {
                "EXISTS (SELECT 1 FROM tg_documents d WHERE d.doc_id = f.file_id \
                 AND d.status = 'failed')"
            }
            Self::All => "1",
        }
    }
}

/// A ready file a build covers, with what its source needs to fetch it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildFile {
    pub source_id: String,
    pub source_kind: String,
    pub source_config: String,
    pub file_id: String,
    pub path: String,
    pub sha256: String,
    pub mime: String,
    pub chunk_count: u64,
}

/// Ready files of `scope`, ordered by source so one job per source can take
/// them in turn.
pub fn build_files(project_pool: &DbPool, scope: BuildScope) -> Result<Vec<BuildFile>> {
    let conn = project_pool
        .read()
        .map_err(|e| anyhow!("project db read: {e}"))?;
    let sql = format!(
        "SELECT f.source_id, s.kind, s.config_json, f.file_id, f.path, f.sha256, f.mime, \
         f.chunk_count FROM source_files f JOIN sources s ON s.source_id = f.source_id \
         WHERE f.status = 'ready' AND {} ORDER BY f.source_id, f.path",
        scope.filter()
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(BuildFile {
            source_id: row.get(0)?,
            source_kind: row.get(1)?,
            source_config: row.get(2)?,
            file_id: row.get(3)?,
            path: row.get(4)?,
            sha256: row.get(5)?,
            mime: row.get(6)?,
            chunk_count: row.get::<_, i64>(7)?.max(0) as u64,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The graph's status with what each build would cost.
#[derive(Debug, Clone, PartialEq)]
pub struct Coverage {
    pub status: tentagraf::GraphStatus,
    /// Fragments of the files each scope would extract (two model calls each
    /// at most; fragments the cache already holds cost none).
    pub missing_fragments: u64,
    pub failed_fragments: u64,
    pub all_fragments: u64,
}

pub fn coverage(project_pool: &DbPool) -> Result<Coverage> {
    let status = {
        let conn = project_pool
            .read()
            .map_err(|e| anyhow!("project db read: {e}"))?;
        tentagraf::status(&conn)?
    };
    let fragments = |scope: BuildScope| -> Result<u64> {
        Ok(build_files(project_pool, scope)?
            .iter()
            .map(|f| f.chunk_count)
            .sum())
    };
    Ok(Coverage {
        missing_fragments: fragments(BuildScope::Missing)?,
        failed_fragments: fragments(BuildScope::Failed)?,
        all_fragments: fragments(BuildScope::All)?,
        status,
    })
}

/// One entity of [`GraphView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphViewEntity {
    pub id: String,
    pub name: String,
    pub file_count: u32,
    pub passage_count: u32,
}

/// A bounded view of the project's TentaGraf for the knowledge tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphView {
    pub entities: Vec<GraphViewEntity>,
    /// `(subject id, predicate, object id)`.
    pub relations: Vec<(String, String, String)>,
    pub entity_total: u64,
    pub relation_total: u64,
}

/// Up to `limit` facts and the entities they join plus the most cited other
/// entities, up to `limit` of them. Every end of a listed fact is listed, so
/// the view never names an entity it cannot show.
pub fn graph_view(project_pool: &DbPool, limit: usize) -> Result<GraphView> {
    let conn = project_pool
        .read()
        .map_err(|e| anyhow!("project db read: {e}"))?;
    let total = |sql: &str| -> Result<u64> {
        Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?.max(0) as u64)
    };
    let entity_total = total("SELECT COUNT(*) FROM tg_entities")?;
    let relation_total = total("SELECT COUNT(*) FROM tg_facts")?;
    let relations: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT subject_id, predicate, object_id FROM tg_facts \
             ORDER BY subject_id, predicate, object_id LIMIT ?1",
        )?
        .query_map([limit as i64], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let ends: std::collections::BTreeSet<&str> = relations
        .iter()
        .flat_map(|(s, _, o)| [s.as_str(), o.as_str()])
        .collect();
    let entity = |row: &rusqlite::Row<'_>| -> rusqlite::Result<GraphViewEntity> {
        Ok(GraphViewEntity {
            id: row.get(0)?,
            name: row.get(1)?,
            file_count: row.get::<_, i64>(2)?.clamp(0, u32::MAX as i64) as u32,
            passage_count: row.get::<_, i64>(3)?.clamp(0, u32::MAX as i64) as u32,
        })
    };
    const ENTITY_ROW: &str = "SELECT e.entity_id, e.display_name, COUNT(DISTINCT p.doc_id), \
         COUNT(pe.passage_id) FROM tg_entities e \
         LEFT JOIN tg_passage_entities pe ON pe.entity_id = e.entity_id \
         LEFT JOIN tg_passages p ON p.passage_id = pe.passage_id";
    let mut entities: Vec<GraphViewEntity> = Vec::new();
    {
        let mut one = conn.prepare(&format!("{ENTITY_ROW} WHERE e.entity_id = ?1 GROUP BY e.entity_id"))?;
        for id in &ends {
            entities.extend(one.query_map([id], entity)?.collect::<rusqlite::Result<Vec<_>>>()?);
        }
    }
    if entities.len() < limit {
        let mut top = conn.prepare(&format!(
            "{ENTITY_ROW} GROUP BY e.entity_id ORDER BY COUNT(pe.passage_id) DESC, e.display_name \
             LIMIT ?1"
        ))?;
        for row in top.query_map([limit as i64], entity)? {
            let row = row?;
            if entities.len() >= limit {
                break;
            }
            if !ends.contains(row.id.as_str()) {
                entities.push(row);
            }
        }
    }
    Ok(GraphView {
        entities,
        relations,
        entity_total,
        relation_total,
    })
}

/// Recomputes every vector of the project's graph with the current embedding
/// model, then every synonym pair. No language-model call: the texts are in
/// the graph. With `only_stale` nothing happens unless the vectors were
/// invalidated - checked under the gate, so of two jobs that both found the
/// graph stale only the first pays for the embeddings. `None` = skipped.
pub async fn reembed(
    router: &Arc<Router>,
    project_pool: &DbPool,
    project_id: &str,
    only_stale: bool,
) -> Result<Option<tentagraf::ReembedReport>> {
    let embedder = RouterEmbedder {
        router: router.clone(),
    };
    let gate = tentagraf::write_gate(project_id).await;
    if only_stale {
        let conn = project_pool
            .read()
            .map_err(|e| anyhow!("project db read: {e}"))?;
        if !tentagraf::index_meta(&conn)?.stale_embeddings {
            return Ok(None);
        }
    }
    Ok(Some(
        tentagraf::reembed(
            project_pool,
            &gate,
            &embedder,
            &embedding_identity(),
            &BuildSettings::default(),
        )
        .await?,
    ))
}

/// Invalidates the vectors of an imported graph built with another embedding
/// model than the one the alias resolves to here. Triples and the OpenIE cache
/// stay, so recomputing the vectors needs no language model. Returns whether
/// the graph was marked; an empty graph has nothing to invalidate.
pub async fn invalidate_foreign_vectors(project_pool: &DbPool, project_id: &str) -> Result<bool> {
    let gate = tentagraf::write_gate(project_id).await;
    let mut conn = project_pool
        .write()
        .map_err(|e| anyhow!("project db write: {e}"))?;
    let meta = tentagraf::index_meta(&conn)?;
    let populated: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tg_passages) OR EXISTS(SELECT 1 FROM tg_entities)",
        [],
        |row| row.get(0),
    )?;
    if !populated || meta.stale_embeddings || meta.embedding_target_model == embedding_identity().target_model {
        return Ok(false);
    }
    let tx = conn.transaction()?;
    tentagraf::mark_stale_embeddings(&tx, &gate)?;
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::tentagraf::openie::{Extraction, OpenIeState};

    /// Deterministic vectors: one axis per known word, so the test controls
    /// which entities are near each other.
    struct WordEmbedder;

    #[async_trait]
    impl TextEmbedder for WordEmbedder {
        async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(texts
                .iter()
                .map(|text| {
                    let mut v = vec![0.1_f32; 6];
                    for (axis, word) in ["alfa", "beta", "nowak", "kraków", "zatrudnia", "kieruje"]
                        .iter()
                        .enumerate()
                    {
                        if text.to_lowercase().contains(word) {
                            v[axis] += 1.0;
                        }
                    }
                    v
                })
                .collect())
        }
    }

    fn project_db() -> (tempfile::TempDir, DbPool) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (pool, _) = super::super::project_db::open_pool_at(tmp.path()).expect("project db");
        super::super::repository::create_source(&pool, "src-1", "document", "Umowy", "{}", "u1")
            .expect("source");
        (tmp, pool)
    }

    fn ready_file(pool: &DbPool, path: &str, chunks: i64) -> String {
        let id = super::super::repository::upsert_source_file(pool, "src-1", path, path, 1, "text/plain")
            .expect("file");
        pool.write()
            .unwrap()
            .execute(
                "UPDATE source_files SET status = 'ready', chunk_count = ?2 WHERE file_id = ?1",
                rusqlite::params![id, chunks],
            )
            .unwrap();
        id
    }

    async fn build(pool: &DbPool, project: &str, file: &str, model: &str) {
        let gate = tentagraf::write_gate(project).await;
        let text = "Spółka Alfa zatrudnia Jana Nowaka w Krakowie.".to_string();
        tentagraf::build_document(
            pool,
            &gate,
            DocumentInput {
                doc_id: file.to_string(),
                embedding: EmbeddingIdentity {
                    alias: EMBEDDINGS_ALIAS.to_string(),
                    target_model: model.to_string(),
                },
                fragments: vec![FragmentInput {
                    chunk_index: 0,
                    ref_id: crate::services::vector::doc_vectors::ref_id_for(file, 0),
                    embedding: WordEmbedder.embed(std::slice::from_ref(&text)).await.unwrap().remove(0),
                    text,
                    openie: FragmentOpenIe::Extracted {
                        extractor_id: "x".into(),
                        extraction: Extraction {
                            state: OpenIeState::Ok,
                            entities: vec!["Alfa".into(), "Jan Nowak".into()],
                            triples: vec![["Alfa".into(), "zatrudnia".into(), "Jan Nowak".into()]],
                        },
                    },
                }],
            },
            &WordEmbedder,
            &BuildSettings::default(),
        )
        .await
        .expect("graph built");
    }

    /// Which files each build scope takes and what the status says they cost.
    #[tokio::test]
    async fn build_scopes_pick_the_files_without_a_ready_graph() {
        let (_tmp, pool) = project_db();
        let built = ready_file(&pool, "a.md", 4);
        let missing = ready_file(&pool, "b.md", 7);
        let failed = ready_file(&pool, "c.md", 2);
        build(&pool, "scopes", &built, &embedding_identity().target_model).await;
        mark_file_failed(&pool, "scopes", &failed, "model down")
            .await
            .expect("marked");

        let ids = |scope| -> Vec<String> {
            build_files(&pool, scope)
                .unwrap()
                .into_iter()
                .map(|f| f.file_id)
                .collect()
        };
        let mut expected_missing = vec![missing.clone(), failed.clone()];
        expected_missing.sort();
        let mut got = ids(BuildScope::Missing);
        got.sort();
        assert_eq!(got, expected_missing);
        assert_eq!(ids(BuildScope::Failed), vec![failed.clone()]);
        assert_eq!(ids(BuildScope::All).len(), 3);

        let coverage = coverage(&pool).expect("coverage");
        assert_eq!(coverage.missing_fragments, 9);
        assert_eq!(coverage.failed_fragments, 2);
        assert_eq!(coverage.all_fragments, 13);
        assert_eq!(coverage.status.documents_failed, 1);
        assert_eq!(coverage.status.files_without_graph, 2);

        let view = graph_view(&pool, 10).expect("view");
        assert_eq!(view.relation_total, 1);
        assert_eq!(view.relations.len(), 1);
        let (subject, predicate, object) = &view.relations[0];
        assert_eq!(predicate, "zatrudnia");
        for end in [subject, object] {
            assert!(
                view.entities.iter().any(|e| &e.id == end),
                "every end of a listed fact is listed"
            );
        }
        assert!(view.entities.iter().all(|e| e.passage_count == 1 && e.file_count == 1));
    }

    /// An archive built with another embedding model: its graph vectors are
    /// invalidated (triples stay), the same model leaves the graph alone, and
    /// the re-embedding needs no language model.
    #[tokio::test]
    async fn a_foreign_embedding_space_is_invalidated_and_recomputed_without_a_model() {
        let (_tmp, pool) = project_db();
        let file = ready_file(&pool, "a.md", 1);
        let local = embedding_identity().target_model;

        build(&pool, "same-space", &file, &local).await;
        assert!(!invalidate_foreign_vectors(&pool, "same-space").await.unwrap());

        let (_tmp2, other) = project_db();
        let file = ready_file(&other, "a.md", 1);
        build(&other, "other-space", &file, "model-from-another-node").await;
        assert!(invalidate_foreign_vectors(&other, "other-space").await.unwrap());
        assert!(
            !invalidate_foreign_vectors(&other, "other-space").await.unwrap(),
            "an already stale graph is not marked twice"
        );
        {
            let conn = other.read().unwrap();
            assert!(tentagraf::index_meta(&conn).unwrap().stale_embeddings);
            let facts: i64 = conn
                .query_row("SELECT COUNT(*) FROM tg_facts", [], |r| r.get(0))
                .unwrap();
            assert_eq!(facts, 1, "the triples survive the invalidation");
        }
        let gate = tentagraf::write_gate("other-space").await;
        let report = tentagraf::reembed(
            &other,
            &gate,
            &WordEmbedder,
            &embedding_identity(),
            &BuildSettings::default(),
        )
        .await
        .expect("re-embedded");
        assert_eq!((report.passages, report.facts), (1, 1));
        let conn = other.read().unwrap();
        let meta = tentagraf::index_meta(&conn).unwrap();
        assert!(!meta.stale_embeddings);
        assert_eq!(meta.embedding_target_model, local);
    }
}
