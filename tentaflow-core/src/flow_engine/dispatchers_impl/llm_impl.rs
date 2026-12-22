// =============================================================================
// Plik: flow_engine/dispatchers_impl/llm_impl.rs
// Opis: LlmDispatcherImpl - wrapper nad
//       `ModelRuntimeExecutor::execute_chat` / `stream_chat`. Mapuje DTO
//       flow-engine (`LlmRequest` / `LlmResponse` / `LlmStreamChunk`)
//       w obie strony z OpenAI-compatible typami runtime.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;
use tokio::time::sleep_until;
use tokio_util::sync::CancellationToken;

use super::{build_user_context, gateway_node_id, is_quota_refusal, ModelRuntimeSlot};
use crate::api::openai::types::{
    ChatCompletionChunk, ChatCompletionRequest, ChatCompletionResponse, Choice, ContentPart,
    FunctionCall, FunctionDefinition, ImageUrl, Message, MessageContent, Tool, ToolCall,
    ToolChoice, Usage,
};
use crate::auth::acl::UserContext;
use crate::compliance::ai_gateway::{AiGateway, AiGatewayContext};
use crate::db::DbPool;
use crate::error::CoreError;
use crate::flow_engine::blob_store::BlobStore;
use crate::flow_engine::dispatcher::FlowOrigin;
use crate::flow_engine::dispatchers::{LlmDispatcher, LlmRequest, LlmResponse, LlmToolSpec};
use crate::flow_engine::envelope::{
    ChatMessage, ChatMessageContent, ChatRole, FinishReason, LlmStreamChunk, LlmToolCall,
    MessagePart, TokenUsage, ToolCallDelta,
};
use crate::services::runtime::context::ExecutionContext as RuntimeContext;
use crate::services::runtime::resolver::LocalNodeIdProvider;
use crate::services::runtime::ExecutorError;
use base64::Engine;
use std::sync::Arc;

pub struct LlmDispatcherImpl {
    runtime: ModelRuntimeSlot,
    /// Etap 3b: BlobStore do rozwijania `MessagePart::Image.blob_ref` na
    /// data URL przed wysłaniem do backendu.
    blobs: Arc<dyn BlobStore>,
    /// Harness §3.4: DbPool backing the AiGateway so every blocking
    /// `execute_chat` opens/finishes one `compliance_ai_events` row. `None` in
    /// tests / DB-less bootstraps - audit is then skipped, generation unchanged.
    db: Option<DbPool>,
    /// Mesh node id stamped on AI audit events and used to find token leases,
    /// resolved per call (see [`gateway_node_id`]).
    node_id: LocalNodeIdProvider,
}

impl LlmDispatcherImpl {
    pub fn new(
        runtime: ModelRuntimeSlot,
        blobs: Arc<dyn BlobStore>,
        db: Option<DbPool>,
        node_id: LocalNodeIdProvider,
    ) -> Self {
        Self {
            runtime,
            blobs,
            db,
            node_id,
        }
    }

    fn runtime(
        &self,
    ) -> Result<std::sync::Arc<crate::services::runtime::executor::ModelRuntimeExecutor>> {
        self.runtime
            .read()
            .as_ref()
            .cloned()
            .ok_or_else(|| anyhow!("LlmDispatcher: ModelRuntimeExecutor not wired"))
    }

    /// Opens a `compliance_ai_events` row for one chat call (blocking or
    /// streaming). Returns `None` when there is no DB (tests) - audit is then a
    /// no-op. The gateway mints a fresh per-call `request_id` (distinct so it
    /// never collides with the routing-layer session event on
    /// `UNIQUE(org_id, request_id)`), while `correlation_id` carries the turn's
    /// shared key from `envelope.meta` so the session row and every per-call row
    /// of one user turn link (§3.4).
    ///
    /// A spent token quota refuses the call for EVERY origin: the error is the
    /// gateway's own `RateLimitExceeded`, so the caller sees a quota error and
    /// nothing is sent to the backend. A BPMN process step additionally must not
    /// run without its audit row or on a quota nobody could read. For any other
    /// origin a failed audit start (e.g. a DB error) must NOT block generation,
    /// so it is logged and treated as "no event".
    fn start_audit_event(
        &self,
        req: &LlmRequest,
        api_req: &ChatCompletionRequest,
    ) -> Result<Option<crate::compliance::ai_gateway::AiEventHandle>> {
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
            parent_run: None,
            caller: None,
            // The process's own organization, not the first one the user joined.
            org_id: req.provenance.org_id.clone(),
            addon_id: None,
            instance_id: None,
            flow_id: req.flow_id.clone(),
            flow_node_id: req.flow_node_id.clone(),
            agent_id: req.agent_id.clone(),
            agent_run_id: req.agent_run_id.clone(),
            correlation_id: req.correlation_id.clone(),
            flow_meta: std::collections::BTreeMap::new(),
            flow_citations: None,
            flow_steps: None,
            run_recorded: None,
            attachments: Default::default(),
            turn: None,
        };
        let mut per_call = api_req.clone();
        per_call.user = None;
        match gateway.start_chat_event(&per_call, user.as_ref(), Some(&context)) {
            Ok(handle) => Ok(Some(handle)),
            Err(error) if is_process || is_quota_refusal(&error) => Err(error),
            Err(error) => {
                tracing::warn!("gateway-aware LLM audit start failed (skipping event): {error}");
                Ok(None)
            }
        }
    }
}

/// Closes an opened audit event as failed on an early-error path, so the row
/// never stays `started` forever. A write failure is not worth masking the
/// original error for.
fn fail_event(event: Option<&crate::compliance::ai_gateway::AiEventHandle>, message: &str) {
    if let Some(event) = event {
        let _ = event.finish_failed(message);
    }
}

/// Builds a minimal `ChatCompletionResponse` from the flow-engine `LlmResponse`
/// so the AiGateway records the real response text, usage and tool calls per
/// call. The gateway only reads content/usage/tool_calls, so the synthetic
/// wrapper is faithful for audit purposes.
fn llm_response_to_chat_response(response: &LlmResponse, model: &str) -> ChatCompletionResponse {
    let tool_calls = if response.tool_calls.is_empty() {
        None
    } else {
        Some(
            response
                .tool_calls
                .iter()
                .map(envelope_tool_call_to_openai)
                .collect(),
        )
    };
    ChatCompletionResponse {
        id: String::new(),
        object: "chat.completion".to_string(),
        created: 0,
        model: model.to_string(),
        choices: vec![Choice {
            index: 0,
            message: Message {
                audio: None,
                role: "assistant".to_string(),
                content: Some(MessageContent::Text(response.content.clone())),
                reasoning_content: response.reasoning_content.clone(),
                name: None,
                tool_calls,
                tool_call_id: None,
            },
            finish_reason: response
                .finish_reason
                .as_openai_str()
                .map(|s| s.to_string()),
            logprobs: None,
        }],
        usage: Some(Usage {
            prompt_tokens: response.usage.prompt_tokens as u32,
            completion_tokens: response.usage.completion_tokens as u32,
            total_tokens: response.usage.total_tokens as u32,
        }),
        system_fingerprint: None,
        transcribed_text: None,
        speaker_id: None,
        speaker_name: None,
        speaker_confidence: None,
        detected_intent: None,
        detected_tools: None,
    }
}

#[async_trait]
impl LlmDispatcher for LlmDispatcherImpl {
    async fn context_tokens(&self, model: &str) -> Option<u32> {
        let db = self.db.as_ref()?;
        crate::db::repository::model_context_tokens(db, model)
            .ok()
            .flatten()
    }

    async fn execute_chat(&self, req: LlmRequest) -> Result<LlmResponse> {
        let cancel = req.cancel_token.clone();
        let deadline = req.deadline;
        let mut api_req = build_chat_request(&req, false, self.blobs.as_ref()).await?;
        // Harness §3.4: open one compliance_ai_events row per call BEFORE
        // dispatch so the prompt is recorded even if the backend hangs / the
        // request is cancelled mid-flight (the event then finishes failed).
        let audit_event = self.start_audit_event(&req, &api_req)?;
        let model = api_req.model.clone();
        let provenance = req.provenance.clone();
        let user = build_user_context(req.user_id, req.user_role.as_deref());
        // §2.5 - the calling flow's stamp travels with the request; a fresh
        // runtime context here would report the nested dispatch as `system`.
        let mut rctx = RuntimeContext::new(user, provenance.origin, provenance.actor);
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.task_kind = provenance.task_kind;
        rctx.private_documents = provenance.private_documents;
        // Cancel + deadline są egzekwowane na poziomie wrappera bo
        // ModelRuntimeExecutor::execute_chat nie eksponuje tych pól.
        // select! w pierwszej kolejności sprawdza cancel/deadline, więc
        // klient disconnect / timeout abort'uje request natychmiast nawet
        // jeśli backend nie odpowiada.
        let runtime = match self.runtime() {
            Ok(runtime) => runtime,
            Err(e) => {
                fail_event(audit_event.as_ref(), &e.to_string());
                return Err(e);
            }
        };
        let mut answer = run_with_deadline_and_cancel(
            runtime.execute_chat(api_req.clone(), &mut rctx),
            deadline,
            cancel.clone(),
        )
        .await;
        let tools_unavailable = drop_refused_tools(&mut api_req, answer.as_ref().err());
        if tools_unavailable {
            answer = run_with_deadline_and_cancel(
                runtime.execute_chat(api_req, &mut rctx),
                deadline,
                cancel,
            )
            .await;
        }
        let response = match answer {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("LlmDispatcher execute_chat: {e}");
                if let Some(event) = audit_event.as_ref() {
                    let _ = event.finish_failed(&msg);
                }
                return Err(super::dispatcher_failure("LlmDispatcher execute_chat", e));
            }
        };

        let served_model = Some(response.model.clone()).filter(|m| !m.is_empty());
        let choice = match response.choices.into_iter().next() {
            Some(c) => c,
            None => {
                let msg = "LlmDispatcher: backend returned 0 choices".to_string();
                if let Some(event) = audit_event.as_ref() {
                    let _ = event.finish_failed(&msg);
                }
                return Err(anyhow!(msg));
            }
        };

        let tool_calls: Vec<LlmToolCall> = choice
            .message
            .tool_calls
            .unwrap_or_default()
            .into_iter()
            .map(openai_tool_call_to_envelope)
            .collect();

        let content = match choice.message.content {
            Some(MessageContent::Text(t)) => t,
            Some(MessageContent::Parts(parts)) => parts
                .into_iter()
                .filter_map(|p| match p {
                    crate::api::openai::types::ContentPart::Text { text } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(""),
            None => String::new(),
        };
        let reasoning_content = choice.message.reasoning_content.clone();

        let usage = response
            .usage
            .map(|u| TokenUsage {
                prompt_tokens: u.prompt_tokens as u64,
                completion_tokens: u.completion_tokens as u64,
                total_tokens: u.total_tokens as u64,
            })
            .unwrap_or_default();

        let finish_reason = openai_finish_to_envelope(choice.finish_reason.as_deref());

        // Native speech from an omni model. Base64 is decoded HERE so nothing
        // downstream has to know the wire format; a payload we cannot decode is
        // dropped with a warning rather than passed on as garbage bytes.
        let audio = choice.message.audio.as_ref().and_then(|a| {
            match base64::engine::general_purpose::STANDARD.decode(&a.data) {
                Ok(bytes) if !bytes.is_empty() => {
                    Some(crate::flow_engine::dispatchers::LlmAudioOut {
                        mime: format!(
                            "audio/{}",
                            req.audio_out
                                .as_ref()
                                .map(|o| o.format.as_str())
                                .unwrap_or("wav")
                        ),
                        bytes,
                        transcript: a.transcript.clone(),
                    })
                }
                Ok(_) => None,
                Err(e) => {
                    tracing::warn!("model returned audio that is not valid base64: {e}");
                    None
                }
            }
        });
        let llm_response = LlmResponse {
            model: served_model,
            audio,
            content,
            reasoning_content,
            usage,
            finish_reason,
            tool_calls,
            tools_unavailable,
        };
        // Finish the audit event with the real response (text, usage, the tool
        // calls the model REQUESTED - their execution outcome lands later via
        // record_tool_execution in tool_exec). Audit-write failure is logged,
        // never propagated: a generated response must still reach the caller.
        if let Some(event) = audit_event.as_ref() {
            let response = llm_response_to_chat_response(&llm_response, &model);
            if let Err(e) = event.finish_success(&response) {
                tracing::warn!("gateway-aware LLM audit finish failed: {e}");
            }
        }
        Ok(llm_response)
    }

    async fn stream_chat(
        &self,
        req: LlmRequest,
    ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
        let cancel = req.cancel_token.clone();
        let deadline = req.deadline;
        let mut api_req = build_chat_request(&req, true, self.blobs.as_ref()).await?;
        // Per-call audit event with the RESOLVED model (api_req.model from the
        // node's config) - the streaming twin of the blocking `execute` path.
        // Without it the only token bump came from the session-level chat event,
        // whose model is empty for flow chats → usage mis-attributed to "".
        // AuditFinishStream finishes it with the streamed usage (incl reasoning).
        let audit_event = self.start_audit_event(&req, &api_req)?;
        let provenance = req.provenance.clone();
        let user = build_user_context(req.user_id, req.user_role.as_deref());
        // §2.5 - the calling flow's stamp travels with the request; a fresh
        // runtime context here would report the nested dispatch as `system`.
        let mut rctx = RuntimeContext::new(user, provenance.origin, provenance.actor);
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.task_kind = provenance.task_kind;
        rctx.private_documents = provenance.private_documents;
        // Pre-handoff: budowa streamu też podlega cancel/deadline. Gdy
        // resolver/strategy się zacina lub backend nie zdąży otworzyć
        // strumienia w czasie, abort'ujemy zanim zwrócimy stream do callera.
        let runtime = match self.runtime() {
            Ok(runtime) => runtime,
            Err(e) => {
                fail_event(audit_event.as_ref(), &e.to_string());
                return Err(e);
            }
        };
        let mut answer = run_with_deadline_and_cancel(
            runtime.stream_chat(api_req.clone(), &mut rctx),
            deadline,
            cancel.clone(),
        )
        .await;
        let mut tools_unavailable = drop_refused_tools(&mut api_req, answer.as_ref().err());
        if tools_unavailable {
            answer = run_with_deadline_and_cancel(
                runtime.stream_chat(api_req, &mut rctx),
                deadline,
                cancel.clone(),
            )
            .await;
        }
        let stream = match answer {
            Ok(stream) => stream,
            Err(e) => {
                let message = format!("LlmDispatcher stream_chat: {e}");
                fail_event(audit_event.as_ref(), &message);
                return Err(super::dispatcher_failure("LlmDispatcher stream_chat", e));
            }
        };

        // Post-handoff: każdy chunk podlega cancel + deadline. Gdy executor
        // (lub klient) anuluje request, stream kończy się przy najbliższym
        // poll'u. Stream EOF i tak zatrzyma backend producer.
        let cancel_for_stream = cancel;
        let mapped = stream.map(move |item| match item {
            Ok(chunk) => Ok(LlmStreamChunk {
                tools_unavailable: std::mem::take(&mut tools_unavailable),
                ..chat_chunk_to_llm_chunk(chunk)
            }),
            Err(e) => Err(super::dispatcher_failure("LlmDispatcher stream chunk", e)),
        });
        let bounded = StreamBoundary::new(Box::pin(mapped), deadline, cancel_for_stream);
        Ok(Box::pin(AuditFinishStream::new(
            Box::pin(bounded),
            audit_event,
        )))
    }
}

/// Takes the tools out of `request` when `error` says the engine refuses them,
/// so the same question can be asked again; answers whether it did. A caller
/// that demanded a tool call gets the refusal: an answer without one is no use.
fn drop_refused_tools(request: &mut ChatCompletionRequest, error: Option<&anyhow::Error>) -> bool {
    let refused = matches!(
        error.and_then(|error| error.downcast_ref::<CoreError>()),
        Some(CoreError::ToolsUnsupported)
    );
    let optional = match &request.tool_choice {
        None => true,
        Some(ToolChoice::String(choice)) => choice != "required",
        Some(_) => false,
    };
    if !refused || !optional {
        return false;
    }
    tracing::warn!(model = %request.model, "the engine refuses tools; asking again without them");
    request.tools = None;
    request.tool_choice = None;
    true
}

/// Wykonuje future z deadline (`tokio::time::timeout`) + cancel
/// (`select!` z `cancel.cancelled()`). Te dwa pola żyją w `LlmRequest`
/// ale `ModelRuntimeExecutor` ich nie czyta - wrapper musi sam je honorować.
async fn run_with_deadline_and_cancel<F, T>(
    fut: F,
    deadline: Option<Instant>,
    cancel: CancellationToken,
) -> Result<T>
where
    F: std::future::Future<Output = std::result::Result<T, ExecutorError>>,
{
    tokio::pin!(fut);
    if let Some(dl) = deadline {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow!("cancelled")),
            _ = sleep_until(dl.into()) => Err(anyhow!("deadline exceeded")),
            res = &mut fut => res.map_err(ExecutorError::into_anyhow),
        }
    } else {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow!("cancelled")),
            res = &mut fut => res.map_err(ExecutorError::into_anyhow),
        }
    }
}

/// Stream wrapper który przerywa kolejne `poll_next` gdy cancel albo
/// deadline minęły. Sam adapter_stream może być nieświadomy cancel'a -
/// my zatrzymujemy konsumpcję na granicy chunka, a backend zauważy
/// rozłączenie po EOF.
struct StreamBoundary<S> {
    inner: Pin<Box<S>>,
    deadline: Option<Instant>,
    cancel: CancellationToken,
    finished: bool,
}

impl<S> StreamBoundary<S> {
    fn new(inner: Pin<Box<S>>, deadline: Option<Instant>, cancel: CancellationToken) -> Self {
        Self {
            inner,
            deadline,
            cancel,
            finished: false,
        }
    }
}

impl<S> futures::Stream for StreamBoundary<S>
where
    S: futures::Stream<Item = Result<LlmStreamChunk>> + Send,
{
    type Item = Result<LlmStreamChunk>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        if self.cancel.is_cancelled() {
            self.finished = true;
            return Poll::Ready(Some(Err(anyhow!("cancelled"))));
        }
        if let Some(dl) = self.deadline {
            if Instant::now() >= dl {
                self.finished = true;
                return Poll::Ready(Some(Err(anyhow!("deadline exceeded"))));
            }
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(None) => {
                self.finished = true;
                Poll::Ready(None)
            }
            other => other,
        }
    }
}

/// Wraps the bounded LLM stream to finish the per-call AiGateway audit event
/// once the stream settles, accumulating the assistant text and the real token
/// usage (the usage-tail carries reasoning tokens too). This is what bumps
/// `token_usage_daily` under the node's RESOLVED model for streaming flow chats
/// - the streaming twin of the blocking `execute` path. Mirrors
/// `ComplianceAuditStream` but for the flow engine's `LlmStreamChunk` shape.
struct AuditFinishStream<S> {
    inner: Pin<Box<S>>,
    event: Option<crate::compliance::ai_gateway::AiEventHandle>,
    usage: Option<TokenUsage>,
    finished: bool,
}

impl<S> AuditFinishStream<S> {
    fn new(
        inner: Pin<Box<S>>,
        event: Option<crate::compliance::ai_gateway::AiEventHandle>,
    ) -> Self {
        Self {
            inner,
            event,
            usage: None,
            finished: false,
        }
    }

    fn finish(&mut self, error: Option<&str>) {
        if self.finished {
            return;
        }
        self.finished = true;
        let Some(event) = self.event.take() else {
            return;
        };
        if let Some(msg) = error {
            let _ = event.finish_failed(msg);
            return;
        }
        let usage = self.usage.map(|u| crate::api::openai::types::Usage {
            prompt_tokens: u.prompt_tokens as u32,
            completion_tokens: u.completion_tokens as u32,
            total_tokens: u.total_tokens as u32,
        });
        // tool_calls stay empty here: per-call tool execution is audited
        // separately; this finish exists for response text + token accounting.
        if let Err(e) = event.finish_stream_success(usage.as_ref(), &[]) {
            tracing::warn!("gateway-aware LLM stream audit finish failed: {e}");
        }
    }
}

impl<S> futures::Stream for AuditFinishStream<S>
where
    S: futures::Stream<Item = Result<LlmStreamChunk>> + Send,
{
    type Item = Result<LlmStreamChunk>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                if let Some(u) = chunk.usage {
                    self.usage = Some(u);
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                // The whole chain: a typed refusal keeps its code below the step's name.
                let msg = format!("{e:#}");
                self.finish(Some(&msg));
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                self.finish(None);
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S> Drop for AuditFinishStream<S> {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Some("stream dropped before completion"));
        }
    }
}

async fn build_chat_request(
    req: &LlmRequest,
    stream: bool,
    blobs: &dyn BlobStore,
) -> Result<ChatCompletionRequest> {
    let mut messages = Vec::with_capacity(req.messages.len());
    for m in &req.messages {
        messages.push(chat_msg_to_openai(m, blobs).await?);
    }
    // Audio out is opt-in and needs BOTH fields: `modalities` says the turn may
    // speak, `audio` says with what voice and container. Sending either to a
    // text-only backend is rejected, so both stay absent unless asked for.
    let (modalities, audio) = match &req.audio_out {
        Some(a) => (
            Some(vec!["text".to_string(), "audio".to_string()]),
            Some(crate::api::openai::types::AudioConfig {
                voice: a.voice.clone(),
                format: a.format.clone(),
            }),
        ),
        None => (None, None),
    };
    Ok(ChatCompletionRequest {
        reasoning_effort: req.reasoning_effort.clone(),
        modalities,
        audio,
        model: req.model.clone(),
        messages,
        temperature: req.temperature,
        max_tokens: req.max_tokens,
        top_p: req.top_p,
        frequency_penalty: req.frequency_penalty,
        presence_penalty: req.presence_penalty,
        stop: if req.stop.is_empty() {
            None
        } else {
            Some(req.stop.clone())
        },
        stream,
        stream_options: None,
        user: None,
        response_format: None,
        tools: if req.tools.is_empty() {
            None
        } else {
            Some(req.tools.iter().map(tool_spec_to_openai).collect())
        },
        tool_choice: req.tool_choice.clone().map(ToolChoice::String),
        n: None,
        memory_options: None,
        audio_input: None,
        extra: Default::default(),
    })
}

fn tool_spec_to_openai(spec: &LlmToolSpec) -> Tool {
    Tool {
        tool_type: "function".to_string(),
        function: FunctionDefinition {
            name: spec.name.clone(),
            description: Some(spec.description.clone()),
            parameters: Some(spec.parameters.clone()),
        },
    }
}

fn openai_tool_call_to_envelope(tc: ToolCall) -> LlmToolCall {
    LlmToolCall {
        id: tc.id,
        name: tc.function.name,
        arguments: tc.function.arguments,
    }
}

/// Reverse mapping used when resending conversation history (a tool loop
/// replays the assistant message that requested the calls) and when the
/// converter rebuilds an OpenAI response from a flow outcome.
pub(crate) fn envelope_tool_call_to_openai(tc: &LlmToolCall) -> ToolCall {
    ToolCall {
        id: tc.id.clone(),
        tool_type: "function".to_string(),
        function: FunctionCall {
            name: tc.name.clone(),
            arguments: tc.arguments.clone(),
        },
    }
}

/// Etap 3b: async - rozwija `MessagePart::Image.blob_ref` przez BlobStore
/// na base64 data URL. `Text` content przechodzi bez async work.
async fn chat_msg_to_openai(m: &ChatMessage, blobs: &dyn BlobStore) -> Result<Message> {
    let content = match &m.content {
        ChatMessageContent::Text(t) => Some(MessageContent::Text(t.clone())),
        ChatMessageContent::Parts(parts) => {
            let mut openai_parts = Vec::with_capacity(parts.len());
            for p in parts {
                match p {
                    MessagePart::Text { text } => {
                        openai_parts.push(ContentPart::Text { text: text.clone() });
                    }
                    MessagePart::Image { blob_ref, detail } => {
                        let bytes = blobs.get(blob_ref).await?;
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        let url = format!("data:{};base64,{}", blob_ref.mime, b64);
                        openai_parts.push(ContentPart::ImageUrl {
                            image_url: ImageUrl {
                                url,
                                detail: Some(detail.clone()),
                            },
                        });
                    }
                    MessagePart::Audio { blob_ref, format } => {
                        // OpenAI audio parts carry RAW base64 - no `data:` URL,
                        // unlike images - and a container code rather than the
                        // MIME type.
                        let bytes = blobs.get(blob_ref).await?;
                        openai_parts.push(ContentPart::InputAudio {
                            input_audio: crate::api::openai::types::InputAudio {
                                data: base64::engine::general_purpose::STANDARD.encode(&bytes),
                                format: format.clone(),
                            },
                        });
                    }
                }
            }
            Some(MessageContent::Parts(openai_parts))
        }
    };
    Ok(Message {
        audio: None,
        role: chat_role_to_str(m.role).to_string(),
        content,
        reasoning_content: m.reasoning_content.clone(),
        name: m.name.clone(),
        tool_calls: m
            .tool_calls
            .as_ref()
            .map(|tcs| tcs.iter().map(envelope_tool_call_to_openai).collect()),
        tool_call_id: m.tool_call_id.clone(),
    })
}

fn chat_role_to_str(r: ChatRole) -> &'static str {
    match r {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Tool => "tool",
    }
}

fn openai_finish_to_envelope(s: Option<&str>) -> FinishReason {
    match s {
        Some("stop") => FinishReason::Stop,
        Some("length") => FinishReason::Length,
        Some("tool_calls") => FinishReason::ToolCalls,
        Some("content_filter") => FinishReason::ContentFilter,
        // Brak finish_reason w response oznacza że backend nie zaraportował -
        // traktujemy jak Stop (najbliższe legacy zachowanie). Cancelled/Error
        // są emitowane wyłącznie w finalizerze executora po cancel/Err.
        _ => FinishReason::Stop,
    }
}

/// Stage 3d Krok 1a: zakładamy **single-choice-per-chunk** invariant -
/// OpenAI streaming protocol emituje osobne SSE events dla każdego choice
/// gdy `n>1` (każdy chunk ma `choices: [{index, delta, ...}]` z jedną
/// pozycją). Bierzemy `chunk.choices.next()` i propagujemy `choice.index`.
/// Wielochunkowe `chunk.choices[..]` (np. backend agreguje multiple
/// choices per emit) **nie są wspierane** w v1 - multi-choice routing
/// fan-out wymagałby zmiany sygnatury z `LlmStreamChunk` na `Vec<...>`,
/// out-of-scope Krok 1.
fn chat_chunk_to_llm_chunk(chunk: ChatCompletionChunk) -> LlmStreamChunk {
    let mut choice_index: u32 = 0;
    let mut text_delta = String::new();
    let mut reasoning_delta: Option<String> = None;
    let mut tool_calls: Vec<ToolCallDelta> = Vec::new();
    let mut finish_reason: Option<FinishReason> = None;
    let model = Some(chunk.model.clone()).filter(|m| !m.is_empty());

    if let Some(choice) = chunk.choices.into_iter().next() {
        choice_index = choice.index;
        if let Some(c) = choice.delta.content {
            text_delta = c;
        }
        if let Some(r) = choice.delta.reasoning_content {
            reasoning_delta = Some(r);
        }
        if let Some(tcs) = choice.delta.tool_calls {
            // Empty strings mean "no delta for this field in this chunk" → None.
            tool_calls = tcs
                .into_iter()
                .map(|tc| {
                    let (function_name, arguments_delta) = match tc.function {
                        Some(f) => (
                            f.name.filter(|s| !s.is_empty()),
                            f.arguments.filter(|s| !s.is_empty()),
                        ),
                        None => (None, None),
                    };
                    ToolCallDelta {
                        index: tc.index,
                        id: tc.id.filter(|s| !s.is_empty()),
                        function_name,
                        arguments_delta,
                    }
                })
                .collect();
        }
        if let Some(fr) = choice.finish_reason {
            finish_reason = Some(openai_finish_to_envelope(Some(&fr)));
        }
    }

    LlmStreamChunk {
        flush_speech: false,
        tools_unavailable: false,
        choice_index,
        text_delta,
        reasoning_delta,
        tool_calls,
        // Przewlekamy realne liczniki z finalnego chunku silnika do flow-engine
        // (executor agreguje to do FlowExecutionOutcome.usage → bump tokenów).
        usage: chunk.usage.map(|u| TokenUsage {
            prompt_tokens: u.prompt_tokens as u64,
            completion_tokens: u.completion_tokens as u64,
            total_tokens: u.total_tokens as u64,
        }),
        perf: chunk.perf.map(|p| crate::flow_engine::envelope::GenPerf {
            ttft_ms: p.ttft_ms,
            prefill_tps: p.prefill_tps,
            decode_tps: p.decode_tps,
            total_ms: p.total_ms,
        }),
        finish_reason,
        model,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations;
    use crate::flow_engine::blob_store::InMemoryBlobStore;
    use crate::flow_engine::dispatcher::CallProvenance;
    use crate::flow_engine::envelope::ChatMessage;
    use rusqlite::Connection;

    fn audit_db() -> DbPool {
        let conn = Connection::open_in_memory().expect("memory db");
        migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn dispatcher_with_db(db: DbPool) -> LlmDispatcherImpl {
        let runtime: ModelRuntimeSlot = Arc::new(parking_lot::RwLock::new(None));
        let blobs: Arc<dyn BlobStore> = Arc::new(InMemoryBlobStore::new());
        LlmDispatcherImpl::new(
            runtime,
            blobs,
            Some(db),
            Arc::new(|| "node-test".to_string()),
        )
    }

    fn org_with_quota_spent(db: &DbPool) -> String {
        let org = crate::services::org::repo::create_organization(
            db, "Process org", "process-org", None, None, None, None,
        )
        .expect("organization")
        .org_id;
        for org_id in [org.as_str(), crate::services::org::DEFAULT_ORG_ID] {
            crate::db::repository::create_token_quota(
                db,
                &crate::db::models::NewTokenQuota {
                    org_id,
                    scope_type: "org",
                    subject_id: None,
                    model_id: None,
                    period: "daily",
                    max_total_tokens: 0,
                    is_active: true,
                },
            )
            .expect("quota");
        }
        org
    }

    fn seed_user(db: &DbPool) {
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO user_accounts (id, username, password_hash) VALUES ('u-proc', 'proc-user', 'x')",
                [],
            )
            .expect("seed user");
    }

    fn process_request(org: &str) -> LlmRequest {
        let provenance = CallProvenance::new(
            FlowOrigin::Process,
            crate::flow_engine::dispatcher::FlowActor::user("u-proc"),
        )
        .with_org(Some(org.to_owned()));
        let mut req = LlmRequest::new("bielik", provenance);
        req.messages = vec![ChatMessage::user("hello")];
        req.user_id = Some("u-proc".into());
        req
    }

    /// A spent quota ends a call before anything is sent, whatever its origin:
    /// the same quota error reaches the caller of the blocking and the streaming
    /// path, and no audit row is opened.
    #[tokio::test]
    async fn a_spent_quota_refuses_every_origin_before_the_backend() {
        let db = audit_db();
        seed_user(&db);
        let org = org_with_quota_spent(&db);
        crate::services::org::repo::add_membership(&db, &org, "u-proc", "role-org-viewer", "test")
            .expect("member");
        let dispatcher = dispatcher_with_db(db.clone());

        let mut ordinary = process_request(&org);
        ordinary.provenance = CallProvenance::system();
        for req in [process_request(&org), ordinary] {
            let error = dispatcher.execute_chat(req.clone()).await.unwrap_err();
            let text = format!("{error:#}");
            assert!(text.contains("token quota exceeded"), "{text}");
            assert!(
                !text.contains("not wired"),
                "the backend must not be reached: {text}"
            );

            let error = dispatcher
                .stream_chat(req)
                .await
                .err()
                .expect("stream refused");
            let text = format!("{error:#}");
            assert!(text.contains("token quota exceeded"), "{text}");
            assert!(
                !text.contains("not wired"),
                "the backend must not be reached: {text}"
            );
        }
        let events: i64 = db
            .read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM compliance_ai_events", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(events, 0);
    }

    /// An audit start that fails for a reason other than the quota only stops a
    /// process step; an ordinary call goes on to the runtime, whose own evidence
    /// is mandatory (see the next test).
    #[tokio::test]
    async fn a_failed_audit_start_stops_only_a_process_call() {
        let db = audit_db();
        seed_user(&db);
        let org = crate::services::org::repo::create_organization(
            &db,
            "Process org",
            "process-org",
            None,
            None,
            None,
            None,
        )
        .expect("organization")
        .org_id;
        // The gateway reads the user's memberships; with that table gone the
        // audit start fails for a reason unrelated to the quota. (A failed audit WRITE never reaches the caller: it runs on
        // the async worker.)
        db.write()
            .unwrap()
            .execute("DROP TABLE org_memberships", [])
            .expect("break the membership lookup");
        let dispatcher = dispatcher_with_db(db.clone());

        let mut process = process_request(&org);
        process.provenance = process.provenance.with_org(None);
        let process_error = dispatcher.execute_chat(process).await.unwrap_err();
        assert!(
            format!("{process_error:#}").contains("no such table: org_memberships"),
            "{process_error:#}"
        );

        let mut ordinary = process_request(&org);
        ordinary.provenance = CallProvenance::system();
        let error = dispatcher.execute_chat(ordinary.clone()).await.unwrap_err();
        assert!(format!("{error:#}").contains("not wired"), "{error:#}");
        let error = dispatcher
            .stream_chat(ordinary)
            .await
            .err()
            .expect("no runtime");
        assert!(format!("{error:#}").contains("not wired"), "{error:#}");
    }

    /// The audit row of an ordinary call may be missing, its evidence may not:
    /// with a model ready to answer, neither a person whose organization cannot
    /// be read nor a call whose attempt cannot be recorded gets to connect to it.
    #[tokio::test]
    async fn no_model_is_reached_without_an_organization_or_a_recorded_attempt() {
        const MODEL: &str = "unreached-chat";
        let backend = std::net::TcpListener::bind("127.0.0.1:0").expect("model listener");
        backend.set_nonblocking(true).expect("nonblocking accept");
        let endpoint = format!("http://{}", backend.local_addr().expect("model address"));
        let state = crate::dispatch::state::AppState::for_test();
        crate::project_studio::ingest::access_test_support::advertise_model(
            &state, "llm", MODEL, &endpoint,
        );
        seed_user(&state.db);
        let dispatcher = dispatcher_with_db(state.db.clone());
        *dispatcher.runtime.write() = state.router.executor();

        let mut person = process_request(crate::services::org::DEFAULT_ORG_ID);
        person.model = MODEL.into();
        person.provenance.origin = FlowOrigin::Chat;
        let mut internal = person.clone();
        internal.provenance = CallProvenance::system();
        internal.user_id = None;
        for (call, fault) in [
            (
                internal,
                "CREATE TRIGGER refuse_attempts BEFORE INSERT ON ml_job_attempts \
                 BEGIN SELECT RAISE(ABORT, 'no evidence'); END;",
            ),
            (
                person,
                "DROP TRIGGER refuse_attempts; DROP TABLE org_memberships;",
            ),
        ] {
            state
                .db
                .write()
                .unwrap()
                .execute_batch(fault)
                .expect("break the evidence");
            let blocking = dispatcher.execute_chat(call.clone()).await.unwrap_err();
            let streaming = dispatcher
                .stream_chat(call)
                .await
                .err()
                .expect("stream refused");
            for error in [blocking, streaming] {
                assert_eq!(
                    super::super::protection_reason(&error),
                    Some("evidence_unavailable"),
                    "{fault}: {error:#}"
                );
            }
        }
        let refused = backend.accept().expect_err("a model was reached");
        assert_eq!(refused.kind(), std::io::ErrorKind::WouldBlock);
        let attempts: i64 = state
            .db
            .read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM ml_job_attempts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(attempts, 0);
    }
}
