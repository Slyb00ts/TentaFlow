// ===== File: flow_engine/node_adapters/knowledge_search.rs -
// KnowledgeSearchNodeAdapter (node_type "knowledge_search", category service).
// Exposes a knowledge source to flows: `search` embeds the Text payload through
// the shared `rag-embeddings` alias (the same space the ingest writes to) and
// queries the source's `passages` namespace; `list_sources` returns its
// document collections. The executing user's access is enforced on every call -
// a flow acts strictly as the user, never as the platform. =====

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers::EmbeddingsRequest;
use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::project_studio::{ingest, knowledge};
use crate::services::knowledge::{KnowledgeHandle, KnowledgeScope};
use crate::services::org::DEFAULT_ORG_ID;

const NODE_TYPE: &str = "knowledge_search";

pub struct KnowledgeSearchNodeAdapter;

impl KnowledgeSearchNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// The acting user. Project knowledge is ACL'd per member, so an
    /// unattended run (no user in the flow context) is refused outright.
    fn user_scope(ctx: &ExecutionContext) -> Result<&str> {
        ctx.user_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("knowledge_search requires a user identity"))
    }

    fn org_scope(ctx: &ExecutionContext) -> String {
        ctx.org_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ORG_ID.to_string())
    }

    /// The block's own `source` handle wins; without one the block works on
    /// the knowledge source Core bound to the run (a project chat), so one
    /// shared flow serves every project without naming any. Nothing in the
    /// envelope can choose the source.
    fn pick_source(node: &FlowNode, ctx: &ExecutionContext) -> Result<KnowledgeHandle> {
        match node
            .config
            .get("source")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            Some(raw) => KnowledgeHandle::parse(raw),
            None => ctx
                .knowledge
                .as_deref()
                .map(|scope| scope.handle())
                .ok_or_else(|| {
                    anyhow!(
                        "knowledge_search: no knowledge source - set 'source' on the block or \
                         run it where Core binds one (a project chat)"
                    )
                }),
        }
    }

    fn pick_source_ids(node: &FlowNode) -> Vec<String> {
        node.config
            .get("source_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn query_text(envelope: &FlowEnvelope) -> Result<String> {
        envelope
            .payload
            .as_text()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                anyhow!(
                    "knowledge_search: search requires a non-empty Text payload, got {}",
                    envelope.payload.kind()
                )
            })
    }

    async fn op_search(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        source: &KnowledgeScope,
        out: &mut FlowEnvelope,
    ) -> Result<()> {
        let query = Self::query_text(envelope)?;
        let top_k = knowledge::clamp_top_k(node.config.get("top_k").and_then(|v| v.as_u64()));
        let source_ids = Self::pick_source_ids(node);

        // Same embedding space the project ingest writes: the shared
        // `rag-embeddings` alias resolved by the platform executor.
        let response = ctx
            .embeddings
            .embed(EmbeddingsRequest {
                model: ingest::EMBEDDINGS_ALIAS.to_string(),
                inputs: vec![query.clone()],
                dimensions: None,
                encoding_format: None,
                user: None,
                extra: serde_json::Map::new(),
                user_id: ctx.user_id.clone(),
                user_role: ctx.user_role.clone(),
                flow_depth: ctx.subflow_depth,
                // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
                provenance: ctx.provenance(),
            })
            .await
            .map_err(|e| dispatcher_failure("knowledge_search: query embedding", e))?;
        let query_vec = response
            .vectors
            .into_iter()
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| anyhow!("knowledge_search: query embedding empty"))?;
        ctx.usage_sink.record(&node.id, response.usage);

        let hits = source
            .search(
                &ctx.vectors,
                Self::user_scope(ctx)?,
                &ctx.excerpts().question(ctx, &query),
                &query_vec,
                &source_ids,
                top_k,
            )
            .await?;

        // Real retrieval hits feed the citations meta the output node and the
        // project chat consume - same channel the `vector` node uses.
        out.passages.extend(hits.iter().map(|hit| {
            let text = hit.text.chars().take(knowledge::DEFAULT_SNIPPET_CHARS).collect::<String>();
            crate::compliance::governance::passages::Passage::selected(hit,&text)
        }));
        out.meta.insert(
            "rag_citations".to_string(),
            knowledge::citations_json(&hits, knowledge::DEFAULT_SNIPPET_CHARS),
        );
        // A downstream `llm` node ignores a Json payload (build_messages only
        // appends Text), so the retrieved passages ground the model through
        // `context.system_prompts` - the same channel the `memory` node uses.
        if !hits.is_empty() {
            let (block, passages) =
                knowledge::context_block(&hits, knowledge::DEFAULT_SNIPPET_CHARS);
            let handles = hits.iter().map(|hit| hit.handle.clone()).collect();
            ctx.protect_documents();
            ctx.excerpts().quote_parts(ctx, &handles, &block, passages);
            out.context.system_prompts.push(block);
        }
        out.payload = FlowValue::Json(knowledge::hits_to_json(
            &hits,
            knowledge::DEFAULT_SNIPPET_CHARS,
        ));
        Ok(())
    }
}

impl Default for KnowledgeSearchNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for KnowledgeSearchNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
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
            .ok_or_else(|| anyhow!("knowledge_search: missing input edge"))?;
        let envelope = &input.envelope;
        let mut out: FlowEnvelope = (**envelope).clone();

        let user_id = Self::user_scope(ctx)?;
        let org = Self::org_scope(ctx);
        let source = Self::pick_source(node, ctx)?;
        let scope = KnowledgeScope::resolve(
            &org,
            user_id,
            &source,
            ctx.knowledge.as_deref(),
            ctx.knowledge_set.as_deref(),
        )?;

        ctx.protect_knowledge(&scope);
        match node
            .config
            .get("operation")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("search")
        {
            "search" => Self::op_search(node, envelope, ctx, &scope, &mut out).await?,
            "list_sources" => {
                let listed = scope.catalog()?.sources_json()?;
                let handles = [scope.handle().to_string()].into();
                ctx.excerpts()
                    .quote_parts(ctx, &handles, &listed.to_string(), Vec::new());
                out.payload = FlowValue::Json(listed);
            }
            other => {
                return Err(anyhow!(
                    "knowledge_search: unknown 'operation'='{other}' (search|list_sources)"
                ))
            }
        }
        scope.recheck(user_id)?;
        if scope.has_shared_input() {
            ctx.mark_shared_input();
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    
    
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::project_studio::{project_db, repository};
    use serde_json::json;
    use std::sync::Arc;

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "pk1".into(),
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
            from_node_id: "trigger".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    /// Registers the process-global Project Studio registry (once per test
    /// binary) and creates one project with an existing on-disk directory.
    /// Returns the fresh project id (unique per call - the registry pool is a
    /// shared OnceLock).
    fn seed_project(owner: &str, members: &[(&str, &str)]) -> String {
        let root =
            std::env::temp_dir().join(format!("tf-ps-know-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).expect("create registry root");
        let _ = crate::project_studio::db::init(&root.join("projects.db"))
            .expect("init project studio registry");

        let project_id = uuid::Uuid::new_v4().to_string();
        let dir = root.join("projects").join(&project_id);
        std::fs::create_dir_all(&dir).expect("create project dir");
        let member_rows: Vec<crate::project_studio::models::MemberInput> = members
            .iter()
            .map(
                |(user, function)| crate::project_studio::models::MemberInput {
                    user_id: user.to_string(),
                    functions: vec![function.to_string()],
                    project_admin: false,
                    expires_at: None,
                },
            )
            .collect();
        repository::create_project(
            &project_id,
            "org-1",
            &format!("proj-{project_id}"),
            "",
            "custom",
            r#"["knowledge"]"#,
            owner,
            &dir.to_string_lossy(),
            "",
            None, false, false, false,
            &member_rows,
        )
        .expect("create project");
        project_id
    }

    #[tokio::test]
    async fn non_member_gets_uniform_denial() {
        let project_id = seed_project("owner-1", &[]);
        let mut ctx = stub_ctx();
        ctx.user_id = Some("intruder".into());
        ctx.org_id = Some("org-1".into());
        let err = KnowledgeSearchNodeAdapter::new()
            .execute(
                &node(json!({"source": format!("project:{project_id}"), "operation": "list_sources"})),
                &[input(FlowValue::Empty)],
                &ctx,
            )
            .await
            .unwrap_err();
        // Non-member and missing project produce the SAME message (no leak).
        let missing = KnowledgeSearchNodeAdapter::new()
            .execute(
                &node(json!({"source": "project:no-such-project", "operation": "list_sources"})),
                &[input(FlowValue::Empty)],
                &ctx,
            )
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), missing.to_string());
        assert!(err.to_string().contains("knowledge source not found or access denied"));
    }

    /// A shared flow serves every project: with no `source` on the block it
    /// works on the source Core bound to the run. A `project_id` in the
    /// envelope - which every node and the model can write - chooses nothing,
    /// and without a bound source the block refuses.
    #[tokio::test]
    async fn the_source_comes_from_the_run_never_from_the_envelope() {
        let project_id = seed_project("owner-4", &[]);
        let other = seed_project("owner-4", &[]);
        let pool = project_db::open(&project_id).expect("open project pool");
        repository::create_source(&pool, "src-m", "document", "Bound docs", "{}", "owner-4")
            .expect("create source");
        let other_pool = project_db::open(&other).expect("open other pool");
        repository::create_source(&other_pool, "src-o", "document", "Other", "{}", "owner-4")
            .expect("create other source");

        let mut ctx = stub_ctx();
        ctx.user_id = Some("owner-4".into());
        ctx.org_id = Some("org-1".into());
        ctx.knowledge = Some(Arc::new(
            crate::services::knowledge::KnowledgeScope::for_project("org-1", &project_id, "owner-4")
                .expect("bound scope"),
        ));

        let mut env = FlowEnvelope::empty();
        env.meta.insert("project_id".into(), json!(other.clone()));
        env.meta.insert("knowledge".into(), json!({"source_id": other.clone()}));
        let out = KnowledgeSearchNodeAdapter::new()
            .execute(
                &node(json!({"source": "", "operation": "list_sources"})),
                &[NodeInput {
                    from_node_id: "trigger".into(),
                    from_port: "full".into(),
                    envelope: Arc::new(env),
                }],
                &ctx,
            )
            .await
            .expect("list_sources of the bound source");
        match &out.payload {
            FlowValue::Json(v) => {
                assert_eq!(v["sources"].as_array().map(Vec::len), Some(1));
                assert_eq!(v["sources"][0]["source_id"].as_str(), Some("src-m"));
            }
            other => panic!("expected Json, got {other:?}"),
        }

        // Without a bound source the envelope still chooses nothing.
        ctx.knowledge = None;
        let mut env = FlowEnvelope::empty();
        env.meta.insert("project_id".into(), json!(other));
        let err = KnowledgeSearchNodeAdapter::new()
            .execute(
                &node(json!({"operation": "list_sources"})),
                &[NodeInput {
                    from_node_id: "trigger".into(),
                    from_port: "full".into(),
                    envelope: Arc::new(env),
                }],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no knowledge source"), "was: {err}");
    }

}
