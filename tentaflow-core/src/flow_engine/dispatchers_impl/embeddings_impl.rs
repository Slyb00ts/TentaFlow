// =============================================================================
// Plik: flow_engine/dispatchers_impl/embeddings_impl.rs
// Opis: EmbeddingsDispatcherImpl - wrapper nad
//       `services::runtime::executor::ModelRuntimeExecutor::execute_embeddings`.
//       Adapter widzi tylko narrow trait. Mutable runtime `ExecutionContext`
//       (resolver/strategy/route_metadata) tworzymy świeży per call,
//       ZASIANY głębokością flow z węzła (`req.flow_depth`), żeby
//       self-referencyjny embeddings-flow trafił w guard rekurencji zamiast
//       resetować głębokość do 0 (RAG C2). Flow-engine ma własny
//       `ExecutionContext` w `node_adapter.rs`; runtime-level state nie
//       wycieka między requestami.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use super::{build_user_context, gateway_node_id, is_quota_refusal, ModelRuntimeSlot};
use crate::api::openai::types::{EmbeddingInput, EmbeddingRequest, EmbeddingResponse};
use crate::flow_engine::dispatchers::{
    EmbeddingsDispatcher, EmbeddingsRequest, EmbeddingsResponse,
};
use crate::auth::acl::UserContext;
use crate::compliance::ai_gateway::{AiEventHandle, AiGateway, AiGatewayContext};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::FlowOrigin;
use crate::flow_engine::envelope::TokenUsage;
use crate::services::runtime::context::ExecutionContext as RuntimeContext;
use crate::services::runtime::executor::ExecutorError;
use crate::services::runtime::resolver::LocalNodeIdProvider;

pub struct EmbeddingsDispatcherImpl {
    runtime: ModelRuntimeSlot,
    /// Backs the AI gateway (quota and audit). `None` in tests and DB-less
    /// bootstraps, where there is nothing to record.
    db: Option<DbPool>,
    /// Mesh node id for the gateway, resolved per call (see [`gateway_node_id`]).
    node_id: LocalNodeIdProvider,
}

impl EmbeddingsDispatcherImpl {
    pub fn new(
        runtime: ModelRuntimeSlot,
        db: Option<DbPool>,
        node_id: LocalNodeIdProvider,
    ) -> Self {
        Self {
            runtime,
            db,
            node_id,
        }
    }

    /// Opens the audit event of an embeddings call, applying the token quota
    /// first. A spent quota refuses the call for every origin. A BPMN process
    /// step also refuses on an unreadable quota or a failed audit start; for any
    /// other origin that failure is logged and the call goes on without an event.
    fn start_audit_event(&self, req: &EmbeddingsRequest) -> Result<Option<AiEventHandle>> {
        let Some(db) = self.db.as_ref() else {
            return Ok(None);
        };
        let is_process = req.provenance.origin == FlowOrigin::Process;
        let mut gateway = AiGateway::new(
            db.clone(),
            gateway_node_id(&self.node_id),
            crate::compliance::ai_gateway::token_quota_enabled(),
        );
        if is_process {
            gateway = gateway.with_strict_quota_reads();
        }
        let user = req.user_id.as_ref().map(|uid| UserContext {
            user_id: uid.clone(),
            role: req.user_role.clone().unwrap_or_else(|| "user".to_string()),
            org_id: None,
        });
        let context = AiGatewayContext {
            org_id: req.provenance.org_id.clone(),
            ..Default::default()
        };
        match gateway.start_embeddings_event(&req.model, &req.inputs, user.as_ref(), Some(&context))
        {
            Ok(handle) => Ok(Some(handle)),
            Err(error) if is_process || is_quota_refusal(&error) => Err(error),
            Err(error) => {
                tracing::warn!("embeddings audit start failed (skipping event): {error}");
                Ok(None)
            }
        }
    }
}

/// Closes the audit event of a call with its outcome, which is what books the call: a served one
/// once, as embedding tokens, a failed or refused one not at all.
fn settle(
    event: Option<&AiEventHandle>,
    outcome: std::result::Result<EmbeddingResponse, ExecutorError>,
) -> Result<EmbeddingResponse> {
    let response = match outcome {
        Ok(response) => response,
        Err(e) => {
            let message = format!("EmbeddingsDispatcher: {e}");
            if let Some(event) = event {
                let _ = event.finish_failed(&message);
            }
            return Err(super::dispatcher_failure(
                "EmbeddingsDispatcher",
                e.into_anyhow(),
            ));
        }
    };
    if let Some(event) = event {
        // Same fallback the edge always used: embeddings have no completion
        // tokens, so a backend that reports only a total still gets counted.
        let tokens = if response.usage.prompt_tokens > 0 {
            response.usage.prompt_tokens
        } else {
            response.usage.total_tokens
        };
        let summary = format!("{} embedding vectors", response.data.len());
        let _ = event.finish_embeddings_success(&summary, i64::from(tokens));
    }
    Ok(response)
}

#[async_trait]
impl EmbeddingsDispatcher for EmbeddingsDispatcherImpl {
    async fn embed(&self, req: EmbeddingsRequest) -> Result<EmbeddingsResponse> {
        if req.inputs.is_empty() {
            return Err(anyhow!("EmbeddingsDispatcher: empty inputs"));
        }

        let input = if req.inputs.len() == 1 {
            EmbeddingInput::Single(req.inputs[0].clone())
        } else {
            EmbeddingInput::Multiple(req.inputs.clone())
        };

        let audit_event = self.start_audit_event(&req)?;
        let flow_depth = req.flow_depth;
        let provenance = req.provenance.clone();
        let user = build_user_context(req.user_id, req.user_role.as_deref());
        let api_req = EmbeddingRequest {
            model: req.model,
            input,
            encoding_format: req.encoding_format.clone(),
            dimensions: req.dimensions,
            user: req.user,
            extra: req.extra,
        };

        // §2.5 - the calling node's stamp travels with the request; a fresh
        // runtime context here would report the inner dispatch as `system`.
        let mut rctx = RuntimeContext::new_with_flow_depth(
            user,
            flow_depth,
            provenance.origin,
            provenance.actor,
        );
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.exact_model = provenance.exact_model;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.private_documents = provenance.private_documents;
        let runtime = match self.runtime.read().as_ref().cloned() {
            Some(runtime) => runtime,
            None => {
                let message = "EmbeddingsDispatcher: ModelRuntimeExecutor not wired";
                if let Some(event) = audit_event.as_ref() {
                    let _ = event.finish_failed(message);
                }
                return Err(anyhow!(message));
            }
        };
        let outcome = runtime.execute_embeddings(api_req, &mut rctx).await;
        let response = settle(audit_event.as_ref(), outcome)?;

        // Cardinality 1:1 z input - sortujemy po `index` żeby kolejność była
        // deterministyczna nawet jeśli backend zwrócił out-of-order.
        let mut data = response.data;
        data.sort_by_key(|d| d.index);
        let vectors = data.into_iter().map(|d| d.embedding).collect();

        Ok(EmbeddingsResponse {
            vectors,
            usage: TokenUsage {
                prompt_tokens: response.usage.prompt_tokens as u64,
                completion_tokens: 0,
                total_tokens: response.usage.total_tokens as u64,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::flow_engine::dispatcher::{CallProvenance, FlowActor};

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("memory db");
        crate::db::migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn request(provenance: CallProvenance) -> EmbeddingsRequest {
        EmbeddingsRequest {
            model: "embed-model".into(),
            inputs: vec!["first".into(), "second".into()],
            dimensions: None,
            encoding_format: None,
            user_id: Some("u-proc".into()),
            user_role: Some("user".into()),
            user: None,
            extra: Default::default(),
            flow_depth: 0,
            provenance,
        }
    }

    fn events(db: &DbPool) -> Vec<(String, String, String)> {
        let conn = db.read().unwrap();
        let mut statement = conn
            .prepare("SELECT org_id, backend, status FROM compliance_ai_events")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn setup() -> (DbPool, String, EmbeddingsDispatcherImpl) {
        let db = db();
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO user_accounts (id, username, password_hash) VALUES ('u-proc', 'proc-user', 'x')",
                [],
            )
            .unwrap();
        let org = crate::services::org::repo::create_organization(
            &db, "Process org", "process-org", None, None, None, None,
        )
        .unwrap()
        .org_id;
        // The gateway serves a person only inside an organization they belong to.
        crate::services::org::repo::add_membership(&db, &org, "u-proc", "role-org-viewer", "test")
            .unwrap();
        let runtime: ModelRuntimeSlot = Arc::new(parking_lot::RwLock::new(None));
        let dispatcher = EmbeddingsDispatcherImpl::new(
            runtime,
            Some(db.clone()),
            Arc::new(|| "node-test".to_string()),
        );
        (db, org, dispatcher)
    }

    fn process(org: &str) -> CallProvenance {
        CallProvenance::new(FlowOrigin::Process, FlowActor::user("u-proc"))
            .with_org(Some(org.to_owned()))
    }

    #[tokio::test]
    async fn a_spent_quota_refuses_a_process_embeddings_call_before_the_backend() {
        let (db, org, dispatcher) = setup();
        crate::db::repository::create_token_quota(
            &db,
            &crate::db::models::NewTokenQuota {
                org_id: &org,
                scope_type: "org",
                subject_id: None,
                model_id: None,
                period: "daily",
                max_total_tokens: 0,
                is_active: true,
            },
        )
        .unwrap();
        let error = dispatcher.embed(request(process(&org))).await.unwrap_err();
        assert!(format!("{error:#}").contains("token quota exceeded"), "{error:#}");
        assert!(events(&db).is_empty(), "a refused call opens no event");
    }

    /// The whole path is tested in `routing::embeddings`, but it needs the classifier to reach a
    /// model. The booking itself does not.
    #[test]
    fn a_served_call_is_booked_once_as_embedding_tokens_and_a_refused_one_never() {
        use crate::api::openai::types::{EmbeddingData, EmbeddingUsage};
        const MODEL: &str = "settle-once-embed";
        let (db, _org, dispatcher) = setup();
        let mut call = request(CallProvenance::system());
        call.model = MODEL.into();
        call.user_id = None;
        call.user_role = None;
        let served = EmbeddingResponse {
            object: "list".into(),
            data: vec![EmbeddingData {
                object: "embedding".into(),
                index: 0,
                embedding: vec![0.1, 0.2, 0.3],
            }],
            model: MODEL.into(),
            usage: EmbeddingUsage {
                prompt_tokens: 1,
                total_tokens: 1,
            },
        };
        let event = dispatcher.start_audit_event(&call).unwrap();
        settle(event.as_ref(), Ok(served)).unwrap();
        let event = dispatcher.start_audit_event(&call).unwrap();
        let refusal = settle(
            event.as_ref(),
            Err(ExecutorError::Protection("classifier_unavailable")),
        )
        .unwrap_err();
        assert_eq!(
            super::super::protection_reason(&refusal),
            Some("classifier_unavailable")
        );

        let mut statuses: Vec<_> = events(&db)
            .into_iter()
            .map(|(_, _, status)| status)
            .collect();
        statuses.sort();
        assert_eq!(statuses, ["failed", "success"]);
        let rows: Vec<_> = crate::services::runtime::token_usage_cache::global()
            .pending_deltas_snapshot()
            .into_iter()
            .filter(|(key, _)| key.model_id == MODEL)
            .collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let totals = &rows[0].1;
        assert_eq!(
            (
                totals.embedding_tokens,
                totals.prompt_tokens,
                totals.completion_tokens,
                totals.request_count
            ),
            (1, 0, 0, 1),
            "{totals:?}"
        );
    }
}
