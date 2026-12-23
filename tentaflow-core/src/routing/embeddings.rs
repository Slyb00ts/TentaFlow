// =============================================================================
// Plik: routing/embeddings.rs
// Opis: Obsluga zapytan o embeddingi przez FlowDispatcher. Jawny flow gdy
//       skonfigurowany; gdy brak - model embeddingów wykonywany bezpośrednio na
//       executorze (EmbeddingsDispatcherImpl → executor.execute_embeddings).
//       `route_embeddings_via_quic` to mesh inbound EXEMPT - direct executor
//       żeby zachować ultra-low latency LAN budżet.
// =============================================================================

use crate::api::openai::types::{EmbeddingRequest, EmbeddingResponse};
use crate::error::{CoreError, Result};
use crate::routing::router::Router;

use tentaflow_protocol::*;
use tracing::debug;

impl Router {
    /// Routuje embeddings request przez flow_engine.
    ///
    /// Wariant z user context - sprawdza ACL ('model', request.model) zanim
    /// uderzymy w backend. ACL deny mapuje na ModelNotFound (404) - nie
    /// ujawniamy istnienia modelu klientom bez dostępu (parytet z 4
    /// pozostałymi default HTTP paths).
    pub async fn route_embeddings_for_user(
        &self,
        request: EmbeddingRequest,
        user: Option<crate::auth::acl::UserContext>,
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        actor: crate::flow_engine::dispatcher::FlowActor,
    ) -> Result<crate::routing::RouteResult<EmbeddingResponse>> {
        self.route_embeddings_in_context(request, user, origin, actor, None)
            .await
    }

    /// [`Self::route_embeddings_for_user`] with the gateway context of the
    /// caller (the organisation an addon acts in, the run it is nested in).
    ///
    /// The call is recorded like a chat call: a run of its own when standalone
    /// (the text sent and a summary of what came back), a child step of the
    /// parent run when nested, nothing for a bus run.
    pub async fn route_embeddings_in_context(
        &self,
        request: EmbeddingRequest,
        user: Option<crate::auth::acl::UserContext>,
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        actor: crate::flow_engine::dispatcher::FlowActor,
        context: Option<crate::compliance::ai_gateway::AiGatewayContext>,
    ) -> Result<crate::routing::RouteResult<EmbeddingResponse>> {
        if let Some(ref u) = user {
            if let Some(ref db) = self.db {
                if !crate::auth::acl::check_access_safe(
                    db,
                    "model",
                    &request.model,
                    &u.user_id,
                    &u.role,
                ) {
                    tracing::warn!(user_id = %u.user_id, model = %request.model, "ACL denied embedding model");
                    return Err(crate::error::CoreError::ModelNotFound {
                        model_name: request.model.clone(),
                    }
                    .into());
                }
            }
        }
        let run = crate::routing::direct_run::DirectRun::begin_embeddings(
            &request,
            origin,
            &actor,
            user.as_ref(),
            self.db.as_ref(),
            context.as_ref(),
            None,
        );
        // Usage is booked by the embeddings dispatcher through the AI gateway,
        // once per backend call; booking it here as well would count it twice.
        let nested = crate::routing::made_inside_a_run(context.as_ref());
        let routed = self
            .route_embeddings_inner(request, user, origin, actor, nested, run.as_ref(),context.as_ref())
            .await;
        if let Some(run) = run {
            match &routed {
                Ok(result) => run.finish_embeddings(&result.response),
                Err(_) => run.finish_failed(),
            }
        }
        routed
    }

    /// Obsluguje zarowno Single jak i Multiple input przez flow_engine.
    /// Multi-input batch propagowany przez `envelope.meta["embeddings_inputs"]`
    /// (JSON array); EmbeddingsNodeAdapter rozpakowuje do EmbeddingsRequest.
    /// inputs. `user` propagowany do `FlowRequestMeta` żeby ACL gate flow
    /// (jeśli admin skonfigurował user-defined flow) widział user_id/role.
    async fn route_embeddings_inner(
        &self,
        request: EmbeddingRequest,
        user: Option<crate::auth::acl::UserContext>,
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        actor: crate::flow_engine::dispatcher::FlowActor,
        nested_in_run: bool,
        run: Option<&super::direct_run::DirectRun>,
        context: Option<&crate::compliance::ai_gateway::AiGatewayContext>,
    ) -> Result<crate::routing::RouteResult<EmbeddingResponse>> {
        debug!("Routing embeddings dla modelu: {}", request.model);

        let t = std::time::Instant::now();

        // Embeddings path zawsze przez FlowDispatcher: jawny flow gdy
        // skonfigurowany, inaczej model embeddingów wykonywany bezpośrednio na
        // executorze (NotFound → direct execution wewnątrz dispatchera).
        if let Some(ref dispatcher) = self.flow_dispatcher {
            let (mut initial, mut meta) =
                crate::services::runtime::executor::embeddings_request_to_initial_envelope(
                    &request,
                    user.clone(),
                    origin,
                    actor.clone(),
                );
            meta.nested_in_run = nested_in_run;
            crate::routing::apply_caller_scope(&mut initial,&mut meta,context);
            if let Some(run) = run {
                run.bind_attempt(&mut meta.settle.lineage.lock());
            }
            // A flow passes a list of one on as a lone text.
            if matches!(&request.input, crate::api::openai::types::EmbeddingInput::Multiple(_)) {
                meta.settle.lineage.lock().texts =
                    crate::compliance::governance::material::Texts::Stored;
            }
            match dispatcher
                .try_dispatch(&request.model, "embeddings", initial, meta)
                .await
            {
                Ok(outcome) => {
                    let expected_count = match &request.input {
                        crate::api::openai::types::EmbeddingInput::Single(_) => 1,
                        crate::api::openai::types::EmbeddingInput::Multiple(texts) => texts.len(),
                    };
                    let response =
                        crate::services::runtime::executor::flow_outcome_to_embedding_response(
                            outcome,
                            &request,
                            expected_count,
                        )
                        .map_err(|e| {
                            crate::error::CoreError::InternalError {
                                message: format!("embeddings flow result: {e}"),
                                source: None,
                            }
                        })?;
                    let metadata = crate::routing::RouteMetadata {
                        served_by_node: crate::mesh::node_info_collector::local_hostname(),
                        backend_type: "flow_engine".to_string(),
                        strategy_used: "flow_dispatch".to_string(),
                        fallbacks_tried: 0,
                        hop_count: 0,
                        latency_ms: Some(t.elapsed().as_secs_f64() * 1000.0),
                        usage: None,
                        finish_reason: None,
                    };
                    return Ok(crate::routing::RouteResult { response, metadata });
                }
                Err(e) => {
                    return Err(crate::routing::dispatch_error_to_core(e, &request.model).into());
                }
            }
        }

        // Stage 3d-0b-final: brak flow_dispatcher (DB-less router) → 500.
        // Direct executor.execute_embeddings fallback wycięty.
        let _ = t;
        Err(crate::error::CoreError::InternalError {
            message: format!(
                "flow_dispatcher not wired for embeddings model '{}' - DB-less router \
                 nie wspiera Universal Flow Gateway",
                request.model
            ),
            source: None,
        }
        .into())
    }

    /// Protocol-native embeddings API uzywane przez `mesh/inference_proxy.rs`
    /// gdy peer wysyla `EmbeddingsPayload` przez reverse stream. Deleguje
    /// przez ten sam executor co `/v1/embeddings`, z mesh-forward guardem
    /// (`hop_count = MAX_HOP_COUNT`) zeby peer nie mogl wybic re-forward
    /// loop'u.
    pub async fn route_embeddings_via_quic(
        &self,
        model: &str,
        texts: Vec<String>,
        mut exec_ctx: crate::services::runtime::context::ExecutionContext,
    ) -> Result<tentaflow_protocol::ModelResponse> {
        use crate::api::openai::types::EmbeddingInput;

        debug!("route_embeddings_via_quic: START model={}", model);

        if texts.is_empty() {
            return Err(CoreError::InvalidRequest {
                message: "embeddings request has zero inputs".to_string(),
                details: Some("at least one text is required".to_string()),
            }
            .into());
        }

        let executor =
            self.executor
                .read()
                .clone()
                .ok_or_else(|| CoreError::AllBackendsUnavailable {
                    model_name: model.to_string(),
                })?;

        let request = EmbeddingRequest {
            model: model.to_string(),
            input: if texts.len() == 1 {
                EmbeddingInput::Single(texts[0].clone())
            } else {
                EmbeddingInput::Multiple(texts.clone())
            },
            encoding_format: None,
            dimensions: None,
            user: None,
            extra: serde_json::Map::new(),
        };

        // EXEMPT-MESH-INBOUND (stage 3d v1.5): protocol-native embeddings
        // mesh reverse path - peer forwarduje CBOR ModelRequest, my
        // wykonujemy direct executor żeby zachować ultra-low latency
        // budget (LAN 1-5ms). Plan v1.5 dokumentuje to jako jedyny
        // dozwolony wyjątek od "wszystko przez flow_engine".
        let response = match executor.execute_embeddings(request, &mut exec_ctx).await {
            Ok(r) => r,
            Err(e) => return Err(executor_err_to_core(e, model).into()),
        };

        // Convert `EmbeddingResponse` → protocol-native `ModelResponse`
        // (the reverse handler expects the CBOR-encoded protocol shape).
        let request_id = uuid::Uuid::new_v4().to_string();
        let embeddings: Vec<Vec<f32>> = response.data.into_iter().map(|d| d.embedding).collect();
        let dimensions = embeddings.first().map(|v| v.len()).unwrap_or(0);
        let proto_response = ModelResponse {
            request_id,
            result: ModelResult::Embeddings(EmbeddingsResult {
                embeddings,
                dimensions,
                model: response.model,
            }),
            metrics: None,
        };

        Ok(proto_response)
    }

    /// Protocol-native rerank API uzywane przez `mesh/inference_proxy.rs` gdy
    /// peer wysyla `RerankPayload` przez reverse stream. Lustro
    /// `route_embeddings_via_quic`: ten sam executor co `/v1/rerank`, mesh-forward
    /// guard (`hop_count = MAX_HOP_COUNT`) przeciw re-forward loopowi. Bez tego
    /// rerank na zdalnym wezle pada (odbiorca nie obslugiwal Discriminant Rerank)
    /// i retrieval degradowal do czystego vector order.
    pub(crate) async fn route_rerank_via_quic(
        &self, payload: &RerankPayload, mut exec_ctx: crate::services::runtime::context::ExecutionContext,
    ) -> Result<ModelResponse> {
        use crate::api::openai::types::RerankRequest;

        let executor =
            self.executor
                .read()
                .clone()
                .ok_or_else(|| CoreError::AllBackendsUnavailable {
                    model_name: payload.model.clone(),
                })?;

        let request = RerankRequest {
            model: payload.model.clone(),
            query: payload.query.clone(),
            documents: payload.documents.clone(),
            top_n: payload.top_n.map(|n| n as u32),
        };

        let response = match executor.execute_rerank(request, &mut exec_ctx).await {
            Ok(r) => r,
            Err(e) => return Err(executor_err_to_core(e, &payload.model).into()),
        };

        let results = response
            .results
            .into_iter()
            .map(|e| RerankResultItem {
                index: e.index,
                relevance_score: e.relevance_score,
                document: None,
            })
            .collect();

        Ok(ModelResponse {
            request_id: uuid::Uuid::new_v4().to_string(),
            result: ModelResult::Rerank(RerankResult {
                results,
                model: payload.model.clone(),
            }),
            metrics: None,
        })
    }
}

/// Map executor errors onto typed `CoreError` variants so the OpenAI HTTP
/// layer can serve a precise status code (404 / 400 / 503) instead of a
/// catch-all 500.
pub(crate) fn executor_err_to_core(
    err: crate::services::runtime::executor::ExecutorError,
    model: &str,
) -> CoreError {
    use crate::services::runtime::executor::ExecutorError;
    use crate::services::runtime::resolver::ResolveError;
    match err {
        ExecutorError::Resolve(ResolveError::UnknownModel(m)) => {
            CoreError::ModelNotFound { model_name: m }
        }
        ExecutorError::Resolve(ResolveError::CapabilityUnsupported { requested, .. }) => {
            CoreError::InvalidRequest {
                message: format!(
                    "model '{}' has no candidate matching requested capabilities",
                    requested
                ),
                details: None,
            }
        }
        ExecutorError::Resolve(ResolveError::NoLiveInstance(m)) => {
            CoreError::AllBackendsUnavailable { model_name: m }
        }
        ExecutorError::Resolve(ResolveError::CrossEnvironmentDenied(m)) => {
            CoreError::AllBackendsUnavailable { model_name: m }
        }
        ExecutorError::Resolve(other) => CoreError::InternalError {
            message: format!("alias resolution: {}", other),
            source: None,
        },
        ExecutorError::AllCandidatesFailed { .. } => CoreError::AllBackendsUnavailable {
            model_name: model.to_string(),
        },
        ExecutorError::FlowDispatcherUnavailable
        | ExecutorError::FlowEmptyResult { .. }
        | ExecutorError::Internal(_)
        | ExecutorError::SttRuntimeUnavailable
        | ExecutorError::SttBackend(_) => CoreError::InternalError {
            message: format!("executor: {}", err),
            source: None,
        },
        ExecutorError::SttServiceUnavailable => CoreError::SttServiceUnavailable,
        ExecutorError::FlowFailed { model, error } => {
            crate::routing::chat::flow_error_to_core(&error, &model)
        }
        ExecutorError::Protection(reason) => CoreError::DataProtection { reason },
        ExecutorError::Sla(e) => crate::routing::dispatch_error_to_core(e, model),
        ExecutorError::ToolsUnsupported => CoreError::ToolsUnsupported,
        ExecutorError::Busy {
            backend,
            retry_after_ms,
        } => CoreError::BackendBusy {
            backend,
            retry_after_ms,
        },
        ExecutorError::TransportPendingCutover(_) => CoreError::AllBackendsUnavailable {
            model_name: model.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::api::openai::types::EmbeddingInput;
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};

    fn request(model: &str) -> EmbeddingRequest {
        EmbeddingRequest {
            model: model.to_string(),
            input: EmbeddingInput::Single("hello".to_string()),
            encoding_format: None,
            dimensions: None,
            user: None,
            extra: serde_json::Map::new(),
        }
    }

    fn booked(
        model: &str,
    ) -> Vec<(
        crate::services::runtime::token_usage_cache::UsageKey,
        crate::services::runtime::token_usage_cache::UsageTotals,
    )> {
        crate::services::runtime::token_usage_cache::global()
            .pending_deltas_snapshot()
            .into_iter()
            .filter(|(key, _)| key.model_id == model)
            .collect()
    }

    /// The routing edge books nothing itself: a flow that answers without
    /// calling a model leaves no usage. The one booking of a real call belongs
    /// to the embeddings dispatcher, which tests it on its own; both run
    /// without the classifier that the whole path below needs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_routing_edge_books_no_usage_of_its_own() {
        const MODEL: &str = "booking-edge-embed";
        let state = crate::dispatch::state::AppState::for_test();
        let graph = serde_json::json!({
            "nodes": [
                {"id": "trigger", "type": "trigger", "config": {}},
                {"id": "vectors", "type": "bus_transform", "config": {
                    "instance_id": "tentabus-0badc0de",
                    "expression": "{\"embeddings\": [[0.1, 0.2, 0.3]]}"
                }}
            ],
            "edges": [{"from": "trigger", "to": "vectors", "from_port": "text", "to_port": "in"}]
        })
        .to_string();
        crate::db::repository::create_flow(
            &state.db,
            &crate::db::models::FlowParams {
                name: "Constant vectors",
                description: None,
                is_default: false,
                service_type: Some("embeddings"),
                flow_json: &graph,
                status: "active",
                published_model_name: Some(MODEL),
                actor_user_id: None,
            },
        )
        .expect("flow");

        let served = state
            .router
            .route_embeddings_for_user(
                request(MODEL),
                None,
                FlowOrigin::Dashboard,
                FlowActor::system(),
            )
            .await
            .expect("the flow serves the model");
        assert_eq!(served.response.data[0].embedding, [0.1, 0.2, 0.3]);
        let rows = booked(MODEL);
        assert!(rows.is_empty(), "{rows:?}");
    }

    /// One successful call through the whole stack is booked exactly once, as
    /// embedding tokens: no chat tokens (which quotas count toward
    /// `total_tokens`) and no second booking from the routing edge.
    ///
    /// No text reaches a model before the classifier has read it, so this path
    /// cannot be served without the real one.
    #[tokio::test]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn a_served_call_books_embedding_tokens_exactly_once() {
        use crate::project_studio::ingest::access_test_support::{
            advertise_model, DelayedModel, ModelReply,
        };
        const MODEL: &str = "booking-once-embed";
        // Loading the classifier takes longer than the model server waits for a request.
        tokio::task::spawn_blocking(crate::compliance::privacy::installed_detector)
            .await
            .expect("classifier task")
            .expect("the pinned classifier and ONNX Runtime are installed");
        let state = crate::dispatch::state::AppState::for_test();
        let mut backend = DelayedModel::new(MODEL, ModelReply::Embedding);
        advertise_model(&state, "embeddings", MODEL, &backend.endpoint);

        let router = state.router.clone();
        let call = tokio::spawn(async move {
            router
                .route_embeddings_for_user(
                    request(MODEL),
                    None,
                    FlowOrigin::Dashboard,
                    FlowActor::system(),
                )
                .await
        });
        backend.wait_request().await;
        backend.release();
        call.await.expect("call task").expect("embeddings served");
        backend.finish();

        let rows = booked(MODEL);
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
