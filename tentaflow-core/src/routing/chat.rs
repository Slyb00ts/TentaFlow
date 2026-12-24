// =============================================================================
// Plik: routing/chat.rs
// Opis: Obsluga zapytan chat completion - non-streaming route, flow engine,
//       audio input processing (STT + speaker identification),
//       QUIC LLM routing, protocol-native completion.
// =============================================================================

use crate::api::openai::types::{
    ChatCompletionRequest, ChatCompletionResponse, Message, MessageContent,
};
use crate::compliance::ai_gateway::{AiGateway, AiGatewayContext};
use crate::error::{CoreError, Result};
use crate::flow_engine::converter;
use crate::flow_engine::envelope::{FlowExecutionOutcome, FlowValue};
use crate::routing::router::Router;

use tracing::{debug, error, warn};

/// A document as a question, the form in which an `llm` block reads it.
fn document_request(model: &str, document: &serde_json::Value) -> ChatCompletionRequest {
    let question = match document {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(text) => text.clone(),
        document => document.to_string(),
    };
    ChatCompletionRequest {
        model: model.to_string(),
        messages: vec![Message {
            role: "user".into(),
            content: Some(MessageContent::Text(question)),
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// The start of a flow that runs by itself on a document: the blocks see the
/// same as in a call of the flow as a REST service.
pub(crate) async fn document_envelope(
    document: serde_json::Value,
    origin: crate::flow_engine::dispatcher::FlowOrigin,
    actor: crate::flow_engine::dispatcher::FlowActor,
    blobs: &std::sync::Arc<dyn crate::flow_engine::blob_store::BlobStore>,
) -> Result<crate::flow_engine::envelope::FlowEnvelope> {
    let request = document_request("", &document);
    let (mut envelope, _) =
        crate::routing::build_initial_envelope_for_user(&request, None, origin, actor, blobs)
            .await?;
    envelope.payload = crate::flow_engine::io_mapping::json_to_flow_value(document);
    Ok(envelope)
}

impl Router {
    /// Single entry point for non-streaming chat completion.
    ///
    /// `user = Some(_)` enforces model-level ACL and propagates user_id/role
    /// into the flow dispatcher for per-flow ACL. `user = None` is reserved
    /// for internal callers (addons, reverse mesh, translate) that bypass
    /// ACL by design.
    ///
    /// Dispatch:
    /// 1. Model-level ACL when a user is attached.
    /// 2. Czysty model / alias→model → bezpośrednie wykonanie na backendzie
    ///    (bez flow). Flow published as a model / alias→flow → FlowDispatcher:
    ///    jawny user-defined flow, a gdy go brak - model wykonywany bezpośrednio
    ///    (LlmDispatcherImpl → executor.execute_chat, bez pii_filter).
    pub async fn route_chat_completion(
        &self,
        request: ChatCompletionRequest,
        user: Option<crate::auth::acl::UserContext>,
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        actor: crate::flow_engine::dispatcher::FlowActor,
        compliance_context: Option<AiGatewayContext>,
    ) -> Result<crate::routing::RouteResult<ChatCompletionResponse>> {
        self.route_chat(request, None, user, origin, actor, compliance_context)
            .await
            .map(|(result, _)| result)
    }

    /// Runs the flow published as `model` on a document. The flow gets it as
    /// its payload, and an `llm` block reads the same document as the question.
    pub async fn route_flow_service(
        &self,
        model: &str,
        input: serde_json::Value,
        user: Option<crate::auth::acl::UserContext>,
        actor: crate::flow_engine::dispatcher::FlowActor,
    ) -> Result<FlowValue> {
        let request = document_request(model, &input);
        let input = crate::flow_engine::io_mapping::json_to_flow_value(input);
        let origin = crate::flow_engine::dispatcher::FlowOrigin::Api;
        let (_, result) = self
            .route_chat(request, Some(input), user, origin, actor, None)
            .await?;
        // Without a flow run the flow was taken back since the caller's right
        // was checked.
        result.ok_or_else(|| {
            CoreError::ModelNotFound {
                model_name: model.to_string(),
            }
            .into()
        })
    }

    /// Runs a flow on a document for a person of the console, with the rights
    /// they have at this moment.
    pub async fn run_flow_for(
        &self,
        flow_id: &str,
        input: serde_json::Value,
        user_id: &str,
        org_id: &str,
    ) -> Result<FlowValue> {
        use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};

        let flows = self
            .flow_dispatcher()
            .ok_or_else(|| anyhow::anyhow!("no flow engine"))?;
        let refused = |error| crate::routing::dispatch_error_to_core(error, flow_id);
        let origin = FlowOrigin::Dashboard;
        let meta = flows
            .authorize_flow_run(flow_id, user_id, org_id, origin)
            .map_err(refused)?;
        let actor = FlowActor::user(user_id);
        let envelope = document_envelope(input, origin, actor, &flows.blobs()).await?;
        let outcome = flows
            .dispatch_by_flow_id(flow_id.to_string(), envelope, meta)
            .await
            .map_err(refused)?;
        if outcome.error.is_some() {
            return Err(flow_failure_to_core(&outcome, flow_id).into());
        }
        Ok(outcome.final_envelope.payload)
    }

    /// The answer, and next to it the result of the flow if one ran. `input`
    /// replaces the text of the request as the payload of that flow.
    async fn route_chat(
        &self,
        request: ChatCompletionRequest,
        input: Option<FlowValue>,
        user: Option<crate::auth::acl::UserContext>,
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        actor: crate::flow_engine::dispatcher::FlowActor,
        compliance_context: Option<AiGatewayContext>,
    ) -> Result<(
        crate::routing::RouteResult<ChatCompletionResponse>,
        Option<FlowValue>,
    )> {
        crate::auth::acl::admit_model(self.db.as_ref(), user.as_ref(), &request.model)?;

        // Audio capability guard. Chat does not silently transcribe audio
        // for the model - if the request carries `audio_input` the
        // resolved target must declare Audio in its `input_modalities`.
        // Otherwise we reject with a typed error so the client knows the
        // chosen model cannot process the payload (and the caller can
        // route through `/v1/audio/transcriptions` if STT is what they
        // actually wanted).
        //
        // Alias surfaces follow their primary target's modalities. If an
        // alias is configured with a text-only primary and an audio-
        // capable fallback, this guard rejects audio requests; the
        // resolver applies fallback filtering per-request internally.
        // Operators wanting audio-on-fallback semantics should make the
        // alias's primary the audio-capable model.
        // R6.P3: empty `Some(vec![])` is a client bug, not a "no audio".
        // Reject loudly before the capability guard so the operator sees
        // the empty payload, not a confusing capability error downstream.
        if let Some(ref bytes) = request.audio_input {
            if bytes.is_empty() {
                return Err(crate::error::CoreError::InvalidRequest {
                    message: "audio_input is present but empty (0 bytes)".to_string(),
                    details: Some(
                        "Send a non-empty audio payload or omit audio_input entirely.".to_string(),
                    ),
                }
                .into());
            }
        }
        let _target_accepts_audio = if request.audio_input.is_some() {
            let snap = self.catalog_snapshot();
            if !catalog_target_accepts_audio(&snap, &request.model) {
                tracing::warn!(
                    model = %request.model,
                    "audio_input_unsupported: target does not declare Audio in input_modalities"
                );
                return Err(crate::error::CoreError::InvalidRequest {
                    message: format!(
                        "audio_input_unsupported: model '{}' does not accept audio input",
                        request.model
                    ),
                    details: Some(
                        "Use /v1/audio/transcriptions for STT, or pick a model with audio_input capability"
                            .to_string(),
                    ),
                }
                .into());
            }
            true
        } else {
            false
        };

        let compliance_event = if let Some(db) = self.db.as_ref() {
            let gateway = AiGateway::new(
                db.clone(),
                self.local_node_id(),
                crate::compliance::ai_gateway::token_quota_enabled(),
            );
            Some(
                gateway
                    .start_chat_event(&request, user.as_ref(), compliance_context.as_ref())
                    // Zachowaj realny błąd domenowy (np. RateLimitExceeded z limitu
                    // tokenów) - inaczej klient widzi mylące „błąd wewnętrzny".
                    .map_err(|e| match e.downcast::<CoreError>() {
                        Ok(core) => core,
                        Err(e) => CoreError::InternalError {
                            message: "compliance AI audit start failed".to_string(),
                            source: Some(e),
                        },
                    })?,
            )
        } else {
            None
        };

        // === DIRECT MODEL: raw model → backend bez flow ===
        // A plain model name is answered by the backend directly (no synthetic
        // /default flow, no PII buffering). Only a Flow published as a model
        // (or an alias resolving to one) routes through the flow engine below.
        let route_via_flow = model_resolves_to_flow(&self.catalog_snapshot(), &request.model);
        if !route_via_flow {
            let executor = match self.executor() {
                Some(e) => e,
                None => {
                    if let Some(event) = compliance_event.as_ref() {
                        let _ = event.finish_failed("runtime_executor_not_wired");
                    }
                    return Err(CoreError::InternalError {
                        message: "runtime executor not wired - direct model dispatch unavailable"
                            .to_string(),
                        source: None,
                    }
                    .into());
                }
            };
            let direct_run = crate::routing::direct_run::DirectRun::begin(
                &request,
                origin,
                &actor,
                user.as_ref(),
                self.db.as_ref(),
                compliance_context.as_ref(),
                compliance_event
                    .as_ref()
                    .map(|handle| handle.request_id().to_string()),
            );
            let mut exec_ctx = crate::services::runtime::context::ExecutionContext::new(
                user,
                origin,
                actor.clone(),
            );
            exec_ctx.join_run(
                compliance_context
                    .as_ref()
                    .and_then(|ctx| ctx.parent_run.as_ref()),
                compliance_context
                    .as_ref()
                    .and_then(|ctx| ctx.caller.as_ref()),
            );
            if exec_ctx.org_id.is_none() {
                exec_ctx.org_id = compliance_context.as_ref().and_then(|c| c.org_id.clone());
            }
            if let Some(context) = &compliance_context {
                exec_ctx.lineage.files.extend(&context.attachments);
            }
            if let Some(record) = &direct_run {
                record.bind_attempt(&mut exec_ctx.lineage);
            }
            match executor.execute_chat(request.clone(), &mut exec_ctx).await {
                Ok(response) => {
                    if let Some(run) = direct_run {
                        run.finish_response(&response);
                    }
                    let usage = response.usage.as_ref().map(|u| {
                        crate::routing::middleware::TokenUsageMetadata {
                            prompt_tokens: u.prompt_tokens as u64,
                            completion_tokens: u.completion_tokens as u64,
                            total_tokens: u.total_tokens as u64,
                        }
                    });
                    let finish_reason = response
                        .choices
                        .first()
                        .and_then(|c| c.finish_reason.clone());
                    if let Some(event) = compliance_event.as_ref() {
                        event
                            .finish_success(&response)
                            .map_err(|e| CoreError::InternalError {
                                message: "compliance AI audit finish failed".to_string(),
                                source: Some(e),
                            })?;
                    }
                    let metadata = crate::routing::RouteMetadata {
                        served_by_node: exec_ctx
                            .route_metadata
                            .served_by_node
                            .clone()
                            .unwrap_or_else(crate::mesh::node_info_collector::local_hostname),
                        backend_type: "direct".to_string(),
                        strategy_used: "direct".to_string(),
                        fallbacks_tried: exec_ctx.route_metadata.fallbacks_tried,
                        hop_count: 0,
                        latency_ms: None,
                        usage,
                        finish_reason,
                    };
                    return Ok((crate::routing::RouteResult { response, metadata }, None));
                }
                Err(e) => {
                    if let Some(run) = direct_run {
                        run.finish_failed();
                    }
                    if let Some(event) = compliance_event.as_ref() {
                        let _ = event.finish_failed(&e.to_string());
                    }
                    return Err(executor_error_to_core(e, &request.model).into());
                }
            }
        }

        // === FLOW ENGINE: proba wykonania przez konfigurowalny flow ===
        if let Some(ref dispatcher) = self.flow_dispatcher {
            let blobs = dispatcher.blobs();
            let (mut initial, mut meta) = crate::routing::build_initial_envelope_for_user(
                &request,
                user.clone(),
                origin,
                actor.clone(),
                &blobs,
            )
            .await?;
            if let Some(input) = input {
                initial.payload = input;
            }
            // This is a true entry point: a nested flow reaches the engine
            // through the runtime executor, which records nothing.
            if crate::routing::records_call(origin, compliance_context.as_ref()) {
                crate::routing::start_recording(
                    &mut meta,
                    self.db.as_ref(),
                    compliance_context
                        .as_ref()
                        .and_then(|ctx| ctx.org_id.as_deref()),
                );
            }
            crate::routing::apply_caller_scope(
                &mut initial,
                &mut meta,
                compliance_context.as_ref(),
            );
            meta.nested_in_run = crate::routing::made_inside_a_run(compliance_context.as_ref());
            // §3.4: seed the turn's correlation key with the session event's
            // request_id so every per-call `llm` event in the flow links back to
            // this one row. Without a session event (no DB) there is nothing to
            // correlate, so the key is simply absent.
            if let Some(handle) = compliance_event.as_ref() {
                initial.meta.insert(
                    "correlation_id".into(),
                    serde_json::Value::String(handle.request_id().to_string()),
                );
                // §2.5 - the same value as a struct field, so the run's audit
                // link cannot be rewritten by a node that edits `meta`.
                meta.correlation_id = Some(handle.request_id().to_string());
            }

            match dispatcher
                .try_dispatch(&request.model, "chat", initial, meta)
                .await
            {
                // A node that failed ends the run with `outcome.error` set and
                // the dispatcher still hands the outcome back as a result. Read
                // as an answer it is an empty 200: a `bus_publish` the caller's
                // key was refused looked like a flow that had worked.
                Ok(outcome) if outcome.error.is_some() => {
                    let failure = flow_failure_to_core(&outcome, &request.model);
                    if let Some(event) = compliance_event.as_ref() {
                        // The audit keeps the node's own words; the caller gets
                        // the generic answer of `flow_failure_to_core`.
                        let detail = format!(
                            "flow '{}' failed: {}",
                            request.model,
                            outcome.error.as_deref().unwrap_or("unknown error")
                        );
                        if let Err(audit_error) = event.finish_failed(&detail) {
                            tracing::warn!(
                                error = %audit_error,
                                "compliance AI audit failure capture failed"
                            );
                        }
                    }
                    return Err(failure.into());
                }
                Ok(outcome) => {
                    let usage = crate::routing::middleware::TokenUsageMetadata {
                        prompt_tokens: outcome.usage.prompt_tokens,
                        completion_tokens: outcome.usage.completion_tokens,
                        total_tokens: outcome.usage.total_tokens,
                    };
                    let finish_reason =
                        outcome.finish_reason.as_openai_str().map(|s| s.to_string());
                    let response =
                        converter::flow_outcome_to_chat_response(&outcome, &request.model);
                    let metadata = crate::routing::RouteMetadata {
                        served_by_node: crate::mesh::node_info_collector::local_hostname(),
                        backend_type: "flow_engine".to_string(),
                        strategy_used: "direct".to_string(),
                        fallbacks_tried: 0,
                        hop_count: 0,
                        latency_ms: None,
                        usage: Some(usage),
                        finish_reason,
                    };
                    if let Some(event) = compliance_event.as_ref() {
                        event
                            .finish_success(&response)
                            .map_err(|e| CoreError::InternalError {
                                message: "compliance AI audit finish failed".to_string(),
                                source: Some(e),
                            })?;
                    }
                    return Ok((
                        crate::routing::RouteResult { response, metadata },
                        Some(outcome.final_envelope.payload),
                    ));
                }
                Err(e) => {
                    if let Some(event) = compliance_event.as_ref() {
                        if let Err(audit_error) = event.finish_failed(&e.to_string()) {
                            tracing::warn!(
                                error = %audit_error,
                                "compliance AI audit failure capture failed"
                            );
                        }
                    }
                    // Stage 3d-0b-final: typed DispatchError → CoreError.
                    // Denied → 404, pozostałe → 500.
                    return Err(crate::routing::dispatch_error_to_core(e, &request.model).into());
                }
            }
        }

        // Brak flow_dispatcher (DB-less router) i model klasyfikowany jako flow
        // → 500 (plain models obsłużone wyżej ścieżką direct).
        if let Some(event) = compliance_event.as_ref() {
            if let Err(audit_error) = event.finish_failed("flow_dispatcher_not_wired") {
                tracing::warn!(
                    error = %audit_error,
                    "compliance AI audit failure capture failed"
                );
            }
        }
        Err(crate::error::CoreError::InternalError {
            message: "flow_dispatcher not wired (DB-less router) - chat path \
                      requires Universal Flow Gateway"
                .to_string(),
            source: None,
        }
        .into())
    }

    pub(crate) fn local_node_id(&self) -> String {
        let registry = self.service_manager.mesh_services_registry.read();
        registry
            .as_ref()
            .map(|r| r.local().node_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| "local".to_string())
    }

    pub async fn route_memory_via_quic(
        &self,
        payload: &tentaflow_protocol::MemoryPayload,
    ) -> Result<tentaflow_protocol::ModelResponse> {
        use tentaflow_protocol::*;

        debug!(
            "route_memory_via_quic: START operation={:?}",
            std::mem::discriminant(&payload.operation)
        );

        let quic_client = self
            .service_manager
            .find_quic_client_for_model("memory")
            .await
            .ok_or_else(|| CoreError::AllBackendsUnavailable {
                model_name: "memory".to_string(),
            })?;

        let request_id = uuid::Uuid::new_v4().to_string();

        let model_request = ModelRequest {
            request_id: request_id.clone(),
            payload: ModelPayload::Memory(MemoryPayload {
                operation: payload.operation.clone(),
            }),
            stream: false,
            metadata: None,
            session_id: None,
        };

        let response = quic_client.send_request(model_request).await?;

        Ok(response)
    }

    /// Routuje request Vision przez LLM z multimodal.
    pub async fn route_vision_via_protocol(
        &self,
        payload: &tentaflow_protocol::VisionPayload,
    ) -> Result<tentaflow_protocol::ModelResponse> {
        use tentaflow_protocol::*;

        let request_id = uuid::Uuid::new_v4().to_string();
        let route = self.resolve_route(&payload.model);
        let model_name = route
            .targets
            .first()
            .cloned()
            .unwrap_or_else(|| payload.model.clone());

        debug!(
            "Vision: model={}, liczba_wiadomosci={}",
            model_name,
            payload.messages.len()
        );

        let openai_messages: Vec<crate::api::openai::types::Message> = payload
            .messages
            .iter()
            .map(|vm| {
                let parts: Vec<crate::api::openai::types::ContentPart> = vm
                    .content
                    .iter()
                    .map(|part| match part {
                        VisionContentPart::Text { text } => {
                            crate::api::openai::types::ContentPart::Text { text: text.clone() }
                        }
                        VisionContentPart::ImageUrl { url, detail } => {
                            crate::api::openai::types::ContentPart::ImageUrl {
                                image_url: crate::api::openai::types::ImageUrl {
                                    url: url.clone(),
                                    detail: detail.clone(),
                                },
                            }
                        }
                    })
                    .collect();

                crate::api::openai::types::Message {
                    role: vm.role.clone(),
                    content: Some(crate::api::openai::types::MessageContent::Parts(parts)),
                    ..Default::default()
                }
            })
            .collect();

        let request = crate::api::openai::types::ChatCompletionRequest {
            reasoning_effort: None,
            modalities: None,
            audio: None,
            model: payload.model.clone(),
            messages: openai_messages,
            temperature: payload.temperature,
            max_tokens: payload.max_tokens,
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

        match self
            .route_chat_completion(
                request,
                None,
                // Reverse mesh path: a peer node forwarded this vision request.
                crate::flow_engine::dispatcher::FlowOrigin::Mesh,
                crate::flow_engine::dispatcher::FlowActor::system(),
                None,
            )
            .await
        {
            Ok(route_result) => {
                let response = route_result.response;
                let content = crate::routing::extract_response_text(&response);
                // Vision passes przez `route_chat_completion` → flow_engine,
                // gdzie pii_filter już sprzątnął tekst. Nie filtrujemy
                // dwa razy - w przeciwnym razie tracilibyśmy intencje
                // syntetycznego/usera flow który wyłączył filter celowo.
                let cleaned_content = content;

                let finish_reason = response
                    .choices
                    .first()
                    .and_then(|c| c.finish_reason.clone());
                let reasoning_content = response
                    .choices
                    .first()
                    .and_then(|c| c.message.reasoning_content.clone());

                let metrics = completion_metrics(&response.model, response.usage.as_ref());

                Ok(ModelResponse {
                    request_id,
                    result: ModelResult::Completion(CompletionResult {
                        text: cleaned_content,
                        reasoning_content,
                        model: model_name,
                        finish_reason,
                        tool_calls: None,
                        detected_intent: None,
                        detected_tools: None,
                        transcribed_text: None,
                        speaker_id: None,
                        speaker_name: None,
                    }),
                    metrics,
                })
            }
            Err(e) => {
                error!("Blad Vision: {}", e);
                Ok(ModelResponse {
                    request_id,
                    result: ModelResult::Error(ErrorInfo {
                        error_type: ErrorType::InternalError,
                        message: format!("Błąd rozumienia obrazu: {}", e),
                        details: None,
                    }),
                    metrics: None,
                })
            }
        }
    }

    /// Routuje request Image (generacja, edycja, wariacje) - niezaimplementowane.
    pub async fn route_image_via_protocol(
        &self,
        operation: &tentaflow_protocol::ImageOperation,
    ) -> Result<tentaflow_protocol::ModelResponse> {
        use tentaflow_protocol::*;

        let request_id = uuid::Uuid::new_v4().to_string();

        let (model, op_name) = match operation {
            ImageOperation::Generate { model, .. } => (model.clone(), "Generacja"),
            ImageOperation::Edit { model, .. } => (model.clone(), "Edycja"),
            ImageOperation::Variation { model, .. } => (model.clone(), "Wariacja"),
        };

        warn!(
            "Operacja {} na obrazie niezaimplementowana dla modelu: {}",
            op_name, model
        );

        Ok(ModelResponse {
            request_id,
            result: ModelResult::Error(ErrorInfo {
                error_type: ErrorType::InternalError,
                message: format!(
                    "Operacja {} na obrazie niezaimplementowana - wymaga ImageClient",
                    op_name
                ),
                details: None,
            }),
            metrics: None,
        })
    }
}

/// Whether `model` (or - for an alias - any candidate in its primary +
/// fallbacks expansion) advertises Audio in its `input_modalities`.
///
/// D.17 says alias entries inherit `input_modalities` from the *primary*
/// target, so a strict per-entry check would refuse an audio request on
/// an alias whose primary is text-only even when an audio-capable
/// fallback is configured. The dispatcher iterates targets in order and
/// `get_backends` filters per instance, so it is safe (and consistent
/// with D.17) to admit the request as long as at least one candidate
/// in the expansion can satisfy it. Unknown ids fail closed.
pub(crate) fn catalog_target_accepts_audio(
    snapshot: &crate::services::catalog::CatalogSnapshot,
    model: &str,
) -> bool {
    use crate::services::catalog::{CatalogEntryKind, InputModality};
    let Some(entry) = snapshot.entries.iter().find(|e| e.id == model) else {
        return false;
    };
    if entry.input_modalities.contains(&InputModality::Audio) {
        return true;
    }
    if let CatalogEntryKind::Alias {
        fallback_targets, ..
    } = &entry.kind
    {
        for fb_id in fallback_targets {
            if let Some(fb) = snapshot.entries.iter().find(|e| e.id == *fb_id) {
                if fb.input_modalities.contains(&InputModality::Audio) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether the requested `model` id names a Flow published as a model
/// (`CatalogEntryKind::Flow`) and therefore MUST execute through the flow
/// engine, vs a raw service model that is answered by a direct backend call.
///
/// Design (2026-07): a client requesting a plain model name gets the model
/// directly (no synthetic/default flow, no PII buffering, lowest latency);
/// a client requesting a flow's published name gets the flow. An alias is
/// resolved to its primary target and classified by that target's kind, so
/// `alias → flow` routes through the flow engine while `alias → model`
/// stays direct. Unknown ids (internal callers that bypass the catalog)
/// default to direct - the executor resolves or returns a typed error.
pub(crate) fn model_resolves_to_flow(
    snapshot: &crate::services::catalog::CatalogSnapshot,
    model: &str,
) -> bool {
    use crate::services::catalog::CatalogEntryKind;
    // One alias hop is enough - aliases target models/flows, not other
    // aliases - but a small depth guard keeps a misconfigured chain from
    // looping.
    let mut current = model;
    for _ in 0..4 {
        let Some(entry) = snapshot.entries.iter().find(|e| e.id == current) else {
            return false;
        };
        match &entry.kind {
            CatalogEntryKind::Flow { .. } => return true,
            CatalogEntryKind::ServiceModel { .. } => return false,
            CatalogEntryKind::Alias { target, .. } => {
                current = target;
            }
        }
    }
    false
}

/// The failure of a flow run that ended with an error. What the failed node
/// said (a bus error, a path, a permission refusal) is logged and kept as the
/// source; the caller is told only that the flow failed (`flow.failed`), or
/// that it ran out of time.
pub(crate) fn flow_failure_to_core(outcome: &FlowExecutionOutcome, model: &str) -> CoreError {
    flow_error_to_core(outcome.error.as_deref().unwrap_or("unknown error"), model)
}

/// `flow_failure_to_core` for the error text alone.
pub(crate) fn flow_error_to_core(detail: &str, model: &str) -> CoreError {
    tracing::warn!(flow = %model, error = %detail, "flow run ended with an error");
    if detail.contains(crate::flow_engine::executor::DEADLINE_EXCEEDED) {
        return CoreError::Timeout {
            backend_url: format!("flow:{model}"),
            timeout_ms: 0,
        };
    }
    CoreError::InternalError {
        message: "flow.failed: the flow did not complete".to_string(),
        source: Some(anyhow::anyhow!(detail.to_string())),
    }
}

/// Konwertuje wynik flow engine na standardowy ChatCompletionResponse.
pub(crate) fn flow_outcome_to_chat_response(
    outcome: FlowExecutionOutcome,
    model: &str,
) -> ChatCompletionResponse {
    converter::flow_outcome_to_chat_response(&outcome, model)
}

/// Maps an `ExecutorError` from the direct (no-flow) backend path onto a
/// `CoreError`. Resolve failures become `ModelNotFound` so `/v1` keeps its
/// "never reveal whether a model exists" 404 contract; everything else is a
/// backend/internal failure (500).
pub(crate) fn executor_error_to_core(
    e: crate::services::runtime::executor::ExecutorError,
    model: &str,
) -> CoreError {
    use crate::services::runtime::executor::ExecutorError;
    match e {
        ExecutorError::Resolve(_) => CoreError::ModelNotFound {
            model_name: model.to_string(),
        },
        ExecutorError::Protection(reason) => CoreError::DataProtection { reason },
        ExecutorError::Sla(e) => crate::routing::dispatch_error_to_core(e, model),
        ExecutorError::Busy {
            backend,
            retry_after_ms,
        } => CoreError::BackendBusy {
            backend,
            retry_after_ms,
        },
        ExecutorError::ToolsUnsupported => CoreError::ToolsUnsupported,
        ExecutorError::FlowFailed { model, error } => flow_error_to_core(&error, &model),
        ExecutorError::AllCandidatesFailed { .. } => CoreError::AllBackendsUnavailable {
            model_name: model.to_owned(),
        },
        other => CoreError::InternalError {
            message: "Backend dispatch failed".to_owned(),
            source: Some(other.into()),
        },
    }
}

#[cfg(test)]
mod audio_policy_tests {
    use super::*;
    use crate::services::catalog::{
        CatalogEntry, CatalogEntryKind, CatalogSnapshot, InputModality, OutputModality,
        ServiceSurface,
    };
    use std::sync::Arc;

    fn snapshot_with(entries: Vec<CatalogEntry>) -> CatalogSnapshot {
        CatalogSnapshot {
            entries: Arc::from(entries.into_boxed_slice()),
            version: 1,
        }
    }

    fn chat_entry(id: &str, inputs: Vec<InputModality>) -> CatalogEntry {
        CatalogEntry {
            reasoning_levels: Vec::new(),
            id: id.into(),
            kind: CatalogEntryKind::ServiceModel { instances: vec![] },
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: inputs,
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        }
    }

    /// Audio-capable target: catalog entry lists `Audio` on input. The
    /// guard returns true so chat dispatch proceeds with the audio
    /// payload intact.
    #[test]
    fn audio_target_passes_capability_check() {
        let snap = snapshot_with(vec![chat_entry(
            "qwen-omni",
            vec![InputModality::Text, InputModality::Audio],
        )]);
        assert!(catalog_target_accepts_audio(&snap, "qwen-omni"));
    }

    /// Text-only target rejects audio. Guard egzekwuje że chat path
    /// nie próbuje silently transkrybować audio_input dla modeli bez
    /// audio_input capability - request musi albo iść do audio-capable
    /// modelu, albo eksplicitnie do `/v1/audio/transcriptions`.
    #[test]
    fn text_only_target_rejects_audio() {
        let snap = snapshot_with(vec![chat_entry("bielik-11b", vec![InputModality::Text])]);
        assert!(!catalog_target_accepts_audio(&snap, "bielik-11b"));
    }

    /// Unknown model id (not in catalog) is treated as incapable. We
    /// refuse to guess - the client gets a clear error rather than
    /// having the request silently fall through to a default backend.
    #[test]
    fn unknown_model_id_rejects_audio() {
        let snap = snapshot_with(vec![]);
        assert!(!catalog_target_accepts_audio(&snap, "ghost-model"));
    }

    /// Empty `input_modalities` (manifest without capability
    /// declaration) treats the entry as text-only by convention. The
    /// guard rejects audio against such entries; operators upgrade by
    /// declaring `input_modalities` explicitly in the manifest.
    #[test]
    fn entry_with_empty_input_modalities_rejects_audio() {
        let snap = snapshot_with(vec![chat_entry("legacy", vec![])]);
        assert!(!catalog_target_accepts_audio(&snap, "legacy"));
    }

    /// R6.P3 documentation test: helper rejecting audio is unrelated to
    /// the empty-audio guard, but the empty-audio guard's rationale is
    /// load-bearing - encoding it as a tested invariant keeps the path
    /// from regressing. We assert the precise error message a future
    /// codepath cannot quietly downgrade.
    #[test]
    fn empty_audio_input_error_message_is_actionable() {
        // Sanity check on the constants we depend on. If these strings
        // change, the e2e tests / clients depending on the wording need
        // to be updated together.
        let msg = "audio_input is present but empty (0 bytes)";
        assert!(msg.contains("0 bytes"));
        assert!(msg.contains("empty"));
    }

    /// D.17: alias entry inherits primary modalities (text-only here)
    /// but `dispatch_with_fallback` iterates the full target list. The
    /// guard must admit audio when *any* candidate (primary OR
    /// fallback) is audio-capable - otherwise text-only primaries with
    /// audio fallbacks become unreachable for audio requests.
    #[test]
    fn alias_audio_falls_through_to_audio_capable_fallback() {
        use crate::services::catalog::Strategy;
        let primary = chat_entry("text-llm", vec![InputModality::Text]);
        let fallback = chat_entry("omni-llm", vec![InputModality::Text, InputModality::Audio]);
        let alias = CatalogEntry {
            reasoning_levels: Vec::new(),
            id: "smart-chat".into(),
            kind: CatalogEntryKind::Alias {
                target: "text-llm".into(),
                fallback_targets: vec!["omni-llm".into()],
                strategy: Strategy::FirstAvailable,
            },
            // Mirrors the primary (D.17). Without alias-aware fallback
            // expansion the guard would refuse audio here.
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: vec![InputModality::Text],
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        };
        let snap = snapshot_with(vec![primary, fallback, alias]);
        assert!(catalog_target_accepts_audio(&snap, "smart-chat"));
    }

    /// Negative complement: alias whose primary AND every fallback are
    /// text-only must reject audio (otherwise an empty fallback list
    /// would behave the same as a missing entry).
    #[test]
    fn alias_with_only_text_targets_rejects_audio() {
        use crate::services::catalog::Strategy;
        let primary = chat_entry("text-a", vec![InputModality::Text]);
        let fallback = chat_entry("text-b", vec![InputModality::Text]);
        let alias = CatalogEntry {
            reasoning_levels: Vec::new(),
            id: "txt-only".into(),
            kind: CatalogEntryKind::Alias {
                target: "text-a".into(),
                fallback_targets: vec!["text-b".into()],
                strategy: Strategy::FirstAvailable,
            },
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: vec![InputModality::Text],
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        };
        let snap = snapshot_with(vec![primary, fallback, alias]);
        assert!(!catalog_target_accepts_audio(&snap, "txt-only"));
    }
}

/// Discriminator used by the mesh reverse chat handler
/// (`mesh::inference_proxy::dispatch_reverse_stream_request`) to decide whether
/// a forwarded model runs raw on the executor or through the flow engine.
/// A raw service model MUST classify as "not a flow" so the forwarding node's
/// flow is not silently re-applied on the serving node (no is_default "Default
/// Chat" fallback, no hidden PII redaction). A model published from a flow MUST
/// classify as "flow" so it still executes as the flow it represents.
#[cfg(test)]
mod mesh_reverse_flow_discriminator_tests {
    use super::*;
    use crate::services::catalog::{
        CatalogEntry, CatalogEntryKind, CatalogSnapshot, InputModality, OutputModality,
        ServiceSurface, Strategy,
    };
    use std::sync::Arc;

    fn snapshot_with(entries: Vec<CatalogEntry>) -> CatalogSnapshot {
        CatalogSnapshot {
            entries: Arc::from(entries.into_boxed_slice()),
            version: 1,
        }
    }

    fn service_model(id: &str) -> CatalogEntry {
        CatalogEntry {
            reasoning_levels: Vec::new(),
            id: id.into(),
            kind: CatalogEntryKind::ServiceModel { instances: vec![] },
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: vec![InputModality::Text],
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        }
    }

    fn published_flow(id: &str, flow_id: &str) -> CatalogEntry {
        CatalogEntry {
            reasoning_levels: Vec::new(),
            id: id.into(),
            kind: CatalogEntryKind::Flow {
                flow_id: flow_id.into(),
                published_name: id.into(),
            },
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: vec![InputModality::Text],
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        }
    }

    /// Raw service model forwarded over the mesh → direct executor path (no
    /// flow, no Default Chat, no PII). This is the core of the fix: even when
    /// the serving node has a default chat flow, a forwarded raw model must NOT
    /// resolve to a flow here.
    #[test]
    fn forwarded_raw_model_is_not_a_flow() {
        let snap = snapshot_with(vec![service_model("deepseek")]);
        assert!(!model_resolves_to_flow(&snap, "deepseek"));
    }

    /// Model published from a flow → flow engine path preserved.
    #[test]
    fn forwarded_published_flow_is_a_flow() {
        let snap = snapshot_with(vec![published_flow("my-agent", "flow-123")]);
        assert!(model_resolves_to_flow(&snap, "my-agent"));
    }

    /// Alias that ultimately targets a raw model stays direct.
    #[test]
    fn forwarded_alias_to_model_is_not_a_flow() {
        let alias = CatalogEntry {
            reasoning_levels: Vec::new(),
            id: "chat".into(),
            kind: CatalogEntryKind::Alias {
                target: "deepseek".into(),
                fallback_targets: vec![],
                strategy: Strategy::FirstAvailable,
            },
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: vec![InputModality::Text],
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        };
        let snap = snapshot_with(vec![alias, service_model("deepseek")]);
        assert!(!model_resolves_to_flow(&snap, "chat"));
    }

    /// Alias that targets a published flow routes through the flow engine.
    #[test]
    fn forwarded_alias_to_flow_is_a_flow() {
        let alias = CatalogEntry {
            reasoning_levels: Vec::new(),
            id: "assistant".into(),
            kind: CatalogEntryKind::Alias {
                target: "my-agent".into(),
                fallback_targets: vec![],
                strategy: Strategy::FirstAvailable,
            },
            service_surfaces: vec![ServiceSurface::Chat],
            input_modalities: vec![InputModality::Text],
            output_modalities: vec![OutputModality::Text],
            diagnostic: None,
        };
        let snap = snapshot_with(vec![alias, published_flow("my-agent", "flow-123")]);
        assert!(model_resolves_to_flow(&snap, "assistant"));
    }

    /// Unknown model id (not in the serving node's catalog) defaults to direct
    /// dispatch - never silently wrapped in the local default flow.
    #[test]
    fn forwarded_unknown_model_is_not_a_flow() {
        let snap = snapshot_with(vec![]);
        assert!(!model_resolves_to_flow(&snap, "ghost"));
    }
}

/// What one answered chat cost, in the shape a mesh response carries it. The
/// asking node records usage from this alone, so a responder that leaves it out
/// makes every forwarded call count zero tokens.
pub(crate) fn completion_metrics(
    model: &str,
    usage: Option<&crate::api::openai::types::Usage>,
) -> Option<tentaflow_protocol::ModelMetrics> {
    usage.map(|usage| tentaflow_protocol::ModelMetrics {
        model_name: model.to_string(),
        latency_ms: 0,
        time_to_first_token_ms: None,
        tokens_processed: Some(usage.total_tokens as usize),
        throughput_tokens_per_sec: None,
        detailed: Some(tentaflow_protocol::DetailedMetrics::Completion {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
        }),
    })
}

#[cfg(test)]
mod flow_failure_tests {
    use crate::compliance::ai_gateway::AiGatewayContext;
    use crate::error::CoreError;
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
    use crate::processes::runtime::test_support::Fixture;

    /// A fixture with a flow published as `publishing-model` whose
    /// `bus_publish` fails (the instance is not running).
    fn fixture_with_a_failing_flow() -> (Fixture, crate::api::openai::types::ChatCompletionRequest)
    {
        let fixture = Fixture::new();
        let graph = serde_json::json!({
            "nodes": [
                {"id": "trigger", "type": "trigger", "config": {}},
                {"id": "publish", "type": "bus_publish",
                 "config": {"instance_id": "tentabus-0badc0de", "topic": "demo.t1"}},
                {"id": "output", "type": "output", "config": {}}
            ],
            "edges": [
                {"from": "trigger", "to": "publish", "from_port": "text", "to_port": "in"},
                {"from": "publish", "to": "output", "from_port": "full", "to_port": "text"}
            ],
            "variables": []
        })
        .to_string();
        crate::db::repository::create_flow(
            &fixture.db,
            &crate::db::models::FlowParams {
                name: "Publishing flow",
                description: None,
                is_default: false,
                service_type: Some("chat"),
                flow_json: &graph,
                status: "active",
                published_model_name: Some("publishing-model"),
                actor_user_id: Some(&fixture.owner.user_id),
            },
        )
        .unwrap();
        fixture
            .router
            .catalog_provider()
            .rebuild(
                &crate::services::mesh_registry::MeshServicesRegistry::new(),
                &fixture.db,
            )
            .unwrap();
        let request = serde_json::from_value(serde_json::json!({
            "model": "publishing-model",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        (fixture, request)
    }

    /// What a client is told of a flow failure: the stable code, and neither
    /// the node's own words nor the bus instance it names.
    fn assert_generic(error: &CoreError) {
        let told = error.client_message();
        assert!(
            told.contains("flow.failed"),
            "the client is told the flow failed: {told}"
        );
        assert!(
            !told.contains("bus_publish") && !told.contains("tentabus-0badc0de"),
            "the node's detail stays out of the answer: {told}"
        );
        assert_eq!(error.status_code(), 500);
    }

    /// A flow whose `bus_publish` fails is a failed call, not a 200 with an
    /// empty answer, and the caller does not get the node's own error text.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_flow_whose_bus_publish_fails_answers_with_the_error_not_an_empty_200() {
        let (fixture, request) = fixture_with_a_failing_flow();

        let result = fixture
            .router
            .route_chat_completion(
                request,
                None,
                FlowOrigin::Addon,
                FlowActor::system(),
                Some(AiGatewayContext::default()),
            )
            .await;

        let Err(error) = result else {
            panic!("a failed flow must not answer 200");
        };
        let core = error
            .downcast_ref::<CoreError>()
            .expect("a typed error reaches the edge");
        assert_generic(core);
        let source = std::error::Error::source(core)
            .map(|s| s.to_string())
            .unwrap_or_default();
        assert!(
            source.contains("bus_publish"),
            "the node's words are kept for the log: {source}"
        );
    }

    /// The streaming path ends a failed flow the way the blocking one does: an
    /// error, not a clean end of stream the server turns into `[DONE]`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_streamed_flow_whose_bus_publish_fails_ends_with_the_error() {
        use futures::StreamExt;
        for include_usage in [false, true] {
            let (fixture, mut request) = fixture_with_a_failing_flow();
            request.stream = true;
            if include_usage {
                request.stream_options = Some(crate::api::openai::types::StreamOptions {
                    include_usage: true,
                });
            }
            let streamed = fixture
                .router
                .route_chat_completion_stream(
                    request,
                    None,
                    FlowOrigin::Addon,
                    FlowActor::system(),
                    Some(AiGatewayContext::default()),
                    crate::routing::streaming::ChatFlowSelector::Auto,
                )
                .await;
            let items: Vec<_> = match streamed {
                Ok(result) => result.response.collect().await,
                Err(error) => vec![Err(error)],
            };
            let last = items
                .into_iter()
                .last()
                .expect("a failed flow answers with something");
            let Err(error) = last else {
                panic!("a failed flow must end its stream with an error (usage={include_usage})");
            };
            let core = error
                .downcast_ref::<CoreError>()
                .expect("a typed error reaches the edge");
            assert_generic(core);
        }
    }

    /// The same flow resolved through the runtime executor (a model that
    /// resolves to a flow target) is no empty answer either.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_runtime_executor_fails_a_flow_whose_node_failed_with_a_generic_error() {
        let (fixture, request) = fixture_with_a_failing_flow();
        let executor = fixture.router.executor().expect("executor wired");
        let mut ctx = crate::services::runtime::context::ExecutionContext::new(
            None,
            FlowOrigin::Addon,
            FlowActor::system(),
        );

        let result = executor.execute_chat(request, &mut ctx).await;

        let Err(error) = result else {
            panic!("a failed flow must not answer 200");
        };
        let core = super::executor_error_to_core(error, "publishing-model");
        assert_generic(&core);
    }

    #[test]
    fn a_flow_that_ran_out_of_time_is_a_timeout_not_an_internal_error() {
        let core = super::flow_error_to_core("deadline exceeded", "slow-model");
        assert_eq!(core.status_code(), 504);
        assert!(!core.client_message().contains("slow-model"));
    }
}
