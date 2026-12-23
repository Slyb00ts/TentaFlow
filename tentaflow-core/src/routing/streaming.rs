// =============================================================================
// Plik: routing/streaming.rs
// Opis: Streaming SSE - route_chat_completion_stream, route_to_quic_llm_stream.
//       Audio input (STT + speaker ID), PII filtering w strumieniu, TTS
//       buffering.
// =============================================================================

use crate::api::openai::types::{
    ChatCompletionChunk, ChatCompletionRequest, FunctionCall, ToolCall,
};
use crate::compliance::ai_gateway::{AiEventHandle, AiGateway, AiGatewayContext};
use crate::error::Result;
use crate::flow_engine::blob_store::{BlobRef, BlobStore};
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue};
use crate::routing::router::Router;

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::{FutureExt, Stream, StreamExt};

/// Wybór flow dla streamowanego chatu (`route_chat_completion_stream`).
#[derive(Debug, Clone)]
pub enum ChatFlowSelector {
    /// Standardowa rezolucja: czysty model / alias→model → bezpośrednie
    /// wykonanie na backendzie; alias→flow / flow published as model → flow
    /// engine (jawny flow albo - gdy brak - direct execution).
    Auto,
    /// Konkretny flow użytkownika po ID (wybrany w selektorze czatu).
    FlowId(String),
}

/// A failure inside a flow's stream as its reader gets it. A refusal of data
/// protection keeps its type, because the edge answers it by its code.
fn flow_stream_error(error: &anyhow::Error) -> anyhow::Error {
    match crate::flow_engine::dispatchers_impl::protection_reason(error) {
        Some(reason) => crate::error::CoreError::DataProtection { reason },
        None => crate::error::CoreError::InternalError {
            message: format!("flow stream error: {error}"),
            source: None,
        },
    }
    .into()
}

/// Bridge `StreamingExecution.stream` (CBOR `EnvelopeDelta::Llm`) na strumień
/// `ChatCompletionChunk` zgodny z OpenAI SSE. Outcome receiver z executor'a
/// jest spawnowany do background task'a (per plan: routing nie czeka na
/// outcome). Disconnect klienta propaguje się przez `CancelOnDropStream`
/// wstawiony przez SSE wrapper. PII cleaning siedzi w `pii_filter`
/// StreamingNodeAdapter wewnątrz flow_engine (Krok 6) - wire layer już
/// nie filtruje.
///
/// `citations`, when the caller asked for them, receives the run's citations
/// as soon as the outcome arrives - always before the stream yields its end.
fn envelope_stream_to_chunk_stream(
    stream_exec: crate::flow_engine::executor::StreamingExecution,
    model: String,
    include_usage: bool,
    citations: Option<crate::routing::FlowCitations>,
) -> std::pin::Pin<
    Box<
        dyn futures::Stream<
                Item = crate::error::Result<crate::api::openai::types::ChatCompletionChunk>,
            > + Send,
    >,
> {
    use crate::flow_engine::envelope::EnvelopeDelta;

    let crate::flow_engine::executor::StreamingExecution {
        stream, outcome, ..
    } = stream_exec;
    let id = format!("flow-{}", uuid::Uuid::new_v4());
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    if !include_usage {
        // Pre-Etap-3a path - no usage tail chunk. The outcome is still read
        // when the stream ends: a node that failed (a `bus_publish` the key
        // was refused) ends the stream cleanly, so without it the caller
        // would see an ordinary empty answer. A detached task awaits it, so
        // the completion is logged also when the client left before the end.
        let (verdict_tx, verdict_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            match outcome.await {
                Ok(o) => {
                    // Published before the verdict is sent: the stream ends only
                    // after the verdict, so its reader finds them in place.
                    if let Some(sink) = &citations {
                        sink.publish(&o.final_envelope.meta);
                    }
                    tracing::info!(
                        latency_ms = o.total_latency_ms,
                        prompt_tokens = o.usage.prompt_tokens,
                        completion_tokens = o.usage.completion_tokens,
                        error = ?o.error,
                        "flow streaming completed"
                    );
                    let _ = verdict_tx.send(o);
                }
                Err(_) => tracing::warn!("flow finalizer dropped without outcome"),
            }
        });
        let id_for_map = id;
        let model_for_map = model.clone();
        let errored = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let errored_in_map = errored.clone();
        let mapped = stream.filter_map(move |item| {
            futures::future::ready(match item {
                Ok(EnvelopeDelta::Llm(c)) => {
                    Some(Ok(make_chunk(&id_for_map, created, &model_for_map, c)))
                }
                // Voice flow invoked on the text-chat surface: its TTS audio
                // deltas are meaningless here - drop them and keep the text
                // stream alive instead of aborting mid-reply. Audio surfaces
                // (FlowInvoke / /v1/audio) consume the same flow's audio.
                Ok(EnvelopeDelta::Audio(_)) => None,
                Err(e) => {
                    errored_in_map.store(true, std::sync::atomic::Ordering::Relaxed);
                    Some(Err(flow_stream_error(&e)))
                }
            })
        });
        let verdict = futures::stream::once(async move {
            let o = verdict_rx.await.ok()?;
            if o.error.is_some() && !errored.load(std::sync::atomic::Ordering::Relaxed) {
                return Some(Err(
                    crate::routing::chat::flow_failure_to_core(&o, &model).into()
                ));
            }
            None
        })
        .filter_map(futures::future::ready);
        return Box::pin(mapped.chain(verdict));
    }

    // include_usage=true: po stream EOF awaiting outcome, emit tail chunk z usage
    // przed `[DONE]`. State machine pilnuje że tail leci dopiero raz, po EOF.
    let composite = futures::stream::unfold(
        SplitState::Producing {
            stream,
            outcome,
            id,
            created,
            model,
            citations,
        },
        move |state| async move {
            match state {
                SplitState::Producing {
                    mut stream,
                    outcome,
                    id,
                    created,
                    model,
                    citations,
                } => loop {
                    match stream.next().await {
                        Some(Ok(EnvelopeDelta::Llm(c))) => {
                            let chunk = make_chunk(&id, created, &model, c);
                            break Some((
                                Ok(chunk),
                                SplitState::Producing {
                                    stream,
                                    outcome,
                                    id,
                                    created,
                                    model,
                                    citations,
                                },
                            ));
                        }
                        // Voice flow on the text-chat surface - TTS audio
                        // deltas are dropped, the text stream continues.
                        Some(Ok(EnvelopeDelta::Audio(_))) => continue,
                        Some(Err(e)) => {
                            break Some((Err(flow_stream_error(&e)), SplitState::Done));
                        }
                        None => {
                            let outcome = outcome.await;
                            if let (Ok(o), Some(sink)) = (&outcome, &citations) {
                                sink.publish(&o.final_envelope.meta);
                            }
                            break match outcome {
                                Ok(o) if o.error.is_some() => Some((
                                    Err(crate::routing::chat::flow_failure_to_core(&o, &model)
                                        .into()),
                                    SplitState::Done,
                                )),
                                Ok(o) => {
                                    let tail = build_flow_tail_chunk(&o, &id, created, &model);
                                    Some((Ok(tail), SplitState::Done))
                                }
                                Err(_) => {
                                    tracing::warn!(
                                        "flow finalizer dropped without outcome - no usage tail"
                                    );
                                    None
                                }
                            };
                        }
                    }
                },
                SplitState::Done => None,
            }
        },
    );
    Box::pin(composite)
}

enum SplitState {
    Producing {
        stream: futures::stream::BoxStream<
            'static,
            crate::error::Result<crate::flow_engine::envelope::EnvelopeDelta>,
        >,
        outcome: tokio::sync::oneshot::Receiver<crate::flow_engine::envelope::FlowExecutionOutcome>,
        id: String,
        created: u64,
        model: String,
        citations: Option<crate::routing::FlowCitations>,
    },
    Done,
}

struct ComplianceAuditStream {
    inner: Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>>,
    event: Option<AiEventHandle>,
    usage: Option<crate::api::openai::types::Usage>,
    tool_calls: Vec<ToolCall>,
    finished: bool,
    // Gdy compliance jest aktywne, strumień jest budowany z usage-tail NIEZALEŻNIE
    // od tego czy klient prosił o include_usage - token accounting (AiGateway
    // bump) musi widzieć realne usage także dla zwykłego streamingu z dashboardu.
    // Jeśli klient NIE prosił o usage, ten tail jest wewnętrzny: zbieramy z niego
    // usage, ale nie przepuszczamy go do klienta.
    emit_usage_to_client: bool,
}

impl ComplianceAuditStream {
    fn new(
        inner: Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>>,
        event: AiEventHandle,
        emit_usage_to_client: bool,
    ) -> Self {
        Self {
            inner,
            event: Some(event),
            usage: None,
            tool_calls: Vec::new(),
            finished: false,
            emit_usage_to_client,
        }
    }

    fn finish_success(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(event) = self.event.take() {
            if let Err(error) = event.finish_stream_success(
                self.usage.as_ref(),
                &self.tool_calls,
            ) {
                tracing::warn!(error = %error, "compliance AI audit stream finish failed");
            }
        }
    }

    fn finish_failed(&mut self, error_message: &str) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(event) = self.event.take() {
            if let Err(error) = event.finish_failed(error_message) {
                tracing::warn!(error = %error, "compliance AI audit stream failure capture failed");
            }
        }
    }
}

impl Stream for ComplianceAuditStream {
    type Item = Result<ChatCompletionChunk>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match self.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    for choice in &chunk.choices {
                        if let Some(tool_calls) = choice.delta.tool_calls.as_ref() {
                            for delta in tool_calls {
                                absorb_tool_call_delta(&mut self.tool_calls, delta);
                            }
                        }
                    }
                    if let Some(usage) = chunk.usage.as_ref() {
                        self.usage = Some(usage.clone());
                        // Usage-tail wymuszony wewnętrznie dla token accountingu:
                        // gdy klient nie prosił o include_usage, nie przepuszczamy
                        // tego tail-chunku (nie niesie treści) dalej.
                        let content_free = chunk
                            .choices
                            .iter()
                            .all(|c| c.delta.content.is_none() && c.delta.tool_calls.is_none());
                        if !self.emit_usage_to_client && content_free {
                            continue;
                        }
                    }
                    return Poll::Ready(Some(Ok(chunk)));
                }
                Poll::Ready(Some(Err(error))) => {
                    let error_message = error.to_string();
                    self.finish_failed(&error_message);
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(None) => {
                    self.finish_success();
                    return Poll::Ready(None);
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl Drop for ComplianceAuditStream {
    fn drop(&mut self) {
        if !self.finished {
            self.finish_failed("stream dropped before completion");
        }
    }
}

/// Hard cap on tool-call slots reassembled from one stream. `delta.index`
/// comes from an untrusted backend (or a remote mesh node) - without a cap
/// a single forged chunk with a huge index would allocate slots until OOM.
const MAX_TOOL_CALL_SLOTS: usize = 256;

/// Reassembles streamed tool-call fragments into full `ToolCall`s for the
/// AI audit record: id/name arrive on the fragment that opens a slot,
/// argument text accumulates across fragments of the same `index`.
fn absorb_tool_call_delta(
    acc: &mut Vec<ToolCall>,
    delta: &crate::api::openai::types::ToolCallDelta,
) {
    let idx = delta.index as usize;
    if idx >= MAX_TOOL_CALL_SLOTS {
        tracing::warn!(
            index = idx,
            "tool-call delta index exceeds slot cap; fragment dropped from audit record"
        );
        return;
    }
    while acc.len() <= idx {
        acc.push(ToolCall {
            id: String::new(),
            tool_type: "function".to_string(),
            function: FunctionCall {
                name: String::new(),
                arguments: String::new(),
            },
        });
    }
    let slot = &mut acc[idx];
    if let Some(id) = &delta.id {
        slot.id = id.clone();
    }
    if let Some(function) = &delta.function {
        if let Some(name) = &function.name {
            slot.function.name.push_str(name);
        }
        if let Some(arguments) = &function.arguments {
            slot.function.arguments.push_str(arguments);
        }
    }
}

fn make_chunk(
    id: &str,
    created: u64,
    model: &str,
    c: crate::flow_engine::envelope::LlmStreamChunk,
) -> crate::api::openai::types::ChatCompletionChunk {
    use crate::api::openai::types::{
        ChatCompletionChunk, ChunkChoice, Delta, FunctionCallDelta, ToolCallDelta,
    };
    ChatCompletionChunk {
        id: id.to_string(),
        object: "chat.completion.chunk".to_string(),
        created,
        model: model.to_string(),
        choices: vec![ChunkChoice {
            // Stage 3d Krok 1: propagate choice_index z LlmStreamChunk
            // (zamiast hardcoded 0). Default 0 dla synthetic + większości
            // backendów; multi-choice n>1 dostaje per-choice value.
            index: c.choice_index,
            delta: Delta {
                role: None,
                content: if c.text_delta.is_empty() {
                    None
                } else {
                    Some(c.text_delta)
                },
                reasoning_content: c.reasoning_delta,
                tool_calls: if c.tool_calls.is_empty() {
                    None
                } else {
                    Some(
                        c.tool_calls
                            .into_iter()
                            .map(|tc| ToolCallDelta {
                                index: tc.index,
                                // "function" is stamped on the slot-opening
                                // fragment (the one carrying the id),
                                // mirroring OpenAI wire behaviour.
                                tool_type: tc.id.is_some().then(|| "function".to_string()),
                                id: tc.id,
                                function: if tc.function_name.is_none()
                                    && tc.arguments_delta.is_none()
                                {
                                    None
                                } else {
                                    Some(FunctionCallDelta {
                                        name: tc.function_name,
                                        arguments: tc.arguments_delta,
                                    })
                                },
                            })
                            .collect(),
                    )
                },
            },
            finish_reason: c
                .finish_reason
                .and_then(|f| f.as_openai_str().map(|s| s.to_string())),
            logprobs: None,
        }],
        system_fingerprint: None,
        audio: None,
        detected_intent: None,
        detected_tools: None,
        transcribed_text: None,
        speaker_id: None,
        speaker_name: None,
        usage: None,
        // Metryki wydajnosci jada na finalnym chunku (trailer LlmStreamChunk
        // niesie perf razem z usage); regular delty maja None.
        perf: c.perf.map(|p| crate::api::openai::types::GenPerf {
            ttft_ms: p.ttft_ms,
            prefill_tps: p.prefill_tps,
            decode_tps: p.decode_tps,
            total_ms: p.total_ms,
        }),
    }
}

fn build_flow_tail_chunk(
    outcome: &crate::flow_engine::envelope::FlowExecutionOutcome,
    id: &str,
    created: u64,
    model: &str,
) -> crate::api::openai::types::ChatCompletionChunk {
    use crate::api::openai::types::{ChatCompletionChunk, Usage};
    ChatCompletionChunk {
        id: id.to_string(),
        object: "chat.completion.chunk".to_string(),
        created,
        model: model.to_string(),
        choices: vec![],
        system_fingerprint: None,
        audio: None,
        detected_intent: None,
        detected_tools: None,
        transcribed_text: None,
        speaker_id: None,
        speaker_name: None,
        usage: Some(Usage {
            prompt_tokens: outcome.usage.prompt_tokens as u32,
            completion_tokens: outcome.usage.completion_tokens as u32,
            total_tokens: outcome.usage.total_tokens as u32,
        }),
        perf: outcome.perf.map(|p| crate::api::openai::types::GenPerf {
            ttft_ms: p.ttft_ms,
            prefill_tps: p.prefill_tps,
            decode_tps: p.decode_tps,
            total_ms: p.total_ms,
        }),
    }
}

/// Etap 3a: state machine która patrzy na `chunk.usage` (stemplowane przez
/// executor.rs::Done arm gdy backend dostarczył DetailedMetrics::Completion).
/// Decyduje per `include_usage` jak wykorzystać:
/// - `false` (default, back-compat): strip `usage` z chunk'u przed wireem.
///   Klient nie prosił, pole nigdy się nie pokazuje.
/// - `true`: emit chunk z `usage: None` (regular finish chunk per OpenAI
///   contract), POTEM emit dodatkowy tail chunk z `choices: []` + `usage`.
///   Dwa chunki z jednego źródłowego (OpenAI requirement).
///
/// Wszystkie chunki bez `usage` (regularne content delta) przepuszczane bez
/// modyfikacji.
///
/// Po Universal Flow Gateway (stage 3d) production path nie używa już tego
/// helpera - usage tail jest budowany w `envelope_stream_to_chunk_stream`
/// bezpośrednio z `FlowExecutionOutcome.usage`. Helper żyje wyłącznie pod
/// `cfg(test)` jako oracle dla testów include_usage semantyki - kasowanie
/// całości razem z testami zostawiłoby bez pokrycia.
#[cfg(test)]
fn apply_include_usage_split<S>(
    inner: S,
    include_usage: bool,
) -> std::pin::Pin<
    Box<
        dyn futures::Stream<
                Item = crate::error::Result<crate::api::openai::types::ChatCompletionChunk>,
            > + Send,
    >,
>
where
    S: futures::Stream<Item = crate::error::Result<crate::api::openai::types::ChatCompletionChunk>>
        + Send
        + 'static,
{
    use crate::api::openai::types::ChatCompletionChunk;

    let inner = Box::pin(inner)
        as std::pin::Pin<
            Box<dyn futures::Stream<Item = crate::error::Result<ChatCompletionChunk>> + Send>,
        >;

    let composite = futures::stream::unfold(
        UsageSplitState::Active {
            inner,
            include_usage,
        },
        |state| async move {
            match state {
                UsageSplitState::Active {
                    mut inner,
                    include_usage,
                } => {
                    let next = match inner.next().await {
                        Some(Ok(c)) => c,
                        Some(Err(e)) => return Some((Err(e), UsageSplitState::Done)),
                        None => return None,
                    };
                    if next.usage.is_none() {
                        // Regular chunk - przepuszczamy bez zmian.
                        return Some((
                            Ok(next),
                            UsageSplitState::Active {
                                inner,
                                include_usage,
                            },
                        ));
                    }
                    // Chunk niesie usage. Decyzja per flag.
                    if !include_usage {
                        // Klient nie prosił - strip usage, emit chunk.
                        let mut stripped = next;
                        stripped.usage = None;
                        return Some((
                            Ok(stripped),
                            UsageSplitState::Active {
                                inner,
                                include_usage,
                            },
                        ));
                    }
                    // include_usage=true: split na finish chunk + tail. Perf
                    // jedzie razem z usage na tailu (oba sa metrykami finalnymi),
                    // wiec przenosimy je z finish chunka tak samo jak usage.
                    let metrics = next.usage.clone();
                    let perf = next.perf.clone();
                    let mut finish_chunk = next;
                    finish_chunk.usage = None;
                    finish_chunk.perf = None;
                    let tail = ChatCompletionChunk {
                        id: finish_chunk.id.clone(),
                        object: "chat.completion.chunk".to_string(),
                        created: finish_chunk.created,
                        model: finish_chunk.model.clone(),
                        choices: vec![],
                        system_fingerprint: None,
                        audio: None,
                        detected_intent: None,
                        detected_tools: None,
                        transcribed_text: None,
                        speaker_id: None,
                        speaker_name: None,
                        usage: metrics,
                        perf,
                    };
                    Some((
                        Ok(finish_chunk),
                        UsageSplitState::EmitTail {
                            tail,
                            inner,
                            include_usage,
                        },
                    ))
                }
                UsageSplitState::EmitTail {
                    tail,
                    inner,
                    include_usage,
                } => Some((
                    Ok(tail),
                    UsageSplitState::Active {
                        inner,
                        include_usage,
                    },
                )),
                UsageSplitState::Done => None,
            }
        },
    );
    Box::pin(composite)
}

#[cfg(test)]
enum UsageSplitState {
    Active {
        inner: std::pin::Pin<
            Box<
                dyn futures::Stream<
                        Item = crate::error::Result<crate::api::openai::types::ChatCompletionChunk>,
                    > + Send,
            >,
        >,
        include_usage: bool,
    },
    EmitTail {
        tail: crate::api::openai::types::ChatCompletionChunk,
        inner: std::pin::Pin<
            Box<
                dyn futures::Stream<
                        Item = crate::error::Result<crate::api::openai::types::ChatCompletionChunk>,
                    > + Send,
            >,
        >,
        include_usage: bool,
    },
    Done,
}

/// A picture in the memory of this server. It goes away with whoever holds this:
/// when the answer ends, fails, or nobody reads it any more.
struct HeldPicture {
    blobs: Arc<dyn BlobStore>,
    picture: BlobRef,
}

impl HeldPicture {
    fn of(initial: &FlowEnvelope, blobs: &Arc<dyn BlobStore>) -> Option<Self> {
        match &initial.payload {
            FlowValue::Image { blob_ref, .. } if blob_ref.is_temporary() => Some(Self {
                blobs: blobs.clone(),
                picture: blob_ref.clone(),
            }),
            _ => None,
        }
    }
}

impl Drop for HeldPicture {
    fn drop(&mut self) {
        // The memory store never waits, so the first poll is the whole delete.
        if let Some(Err(error)) = self.blobs.delete(&self.picture).now_or_never() {
            tracing::error!("a picture sent with a question stays in memory: {error:#}");
        }
    }
}

impl Router {
    /// Routuje chat completion request (STREAMING MODE). Czysty model /
    /// alias→model streamuje wprost z backendu (bez flow, bez PII buforowania).
    /// Flow published as a model / alias→flow idzie przez flow_engine: jawny
    /// user-defined flow, a gdy go brak - model wykonywany BEZPOŚREDNIO na
    /// executorze (bez pii_filter). User-defined blocking-only flow jest
    /// opakowywany w single-chunk stream (wrapper sync→stream w
    /// FlowDispatcher::try_dispatch_streaming). PII cleaning istnieje wyłącznie
    /// jako opcjonalny `pii_filter` node w jawnym flow (PII jest opt-in).
    pub async fn route_chat_completion_stream(
        &self,
        request: ChatCompletionRequest,
        user: Option<crate::auth::acl::UserContext>,
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        actor: crate::flow_engine::dispatcher::FlowActor,
        compliance_context: Option<AiGatewayContext>,
        flow_selector: ChatFlowSelector,
    ) -> Result<
        crate::routing::RouteResult<
            Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>>,
        >,
    > {
        let stream_start = std::time::Instant::now();
        let stream_node_name = crate::mesh::node_info_collector::local_hostname();

        // The console's chat names a flow and no model: the right to that flow,
        // asked for where it starts, is then all there is to ask.
        if !(request.model.is_empty() && matches!(flow_selector, ChatFlowSelector::FlowId(_))) {
            crate::auth::acl::admit_model(self.db.as_ref(), user.as_ref(), &request.model)?;
        }

        // Audio capability guard - mirror of the non-streaming path. Without
        // it a client rejected on `POST /v1/chat/completions` could flip
        // `stream:true` and reach the legacy hidden-STT flow below, which
        // the unified catalog explicitly forbids. Alias surfaces follow
        // their primary target's modalities; an alias whose primary is
        // text-only rejects audio even when an audio-capable fallback
        // exists - fallbacks are filtered per-request inside the resolver,
        // not at the handler boundary.
        // R6.P3: empty `Some(vec![])` is a client bug - reject before
        // capability guard so the operator sees the empty payload, not
        // a confusing capability error downstream.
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
        let target_accepts_audio = if request.audio_input.is_some() {
            let snap = self.catalog_snapshot();
            if !crate::routing::chat::catalog_target_accepts_audio(&snap, &request.model) {
                tracing::warn!(
                    model = %request.model,
                    "audio_input_unsupported (streaming): target does not declare Audio in input_modalities"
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
                    .map_err(|e| match e.downcast::<crate::error::CoreError>() {
                        Ok(core) => core,
                        Err(e) => crate::error::CoreError::InternalError {
                            message: "compliance AI audit stream start failed".to_string(),
                            source: Some(e),
                        },
                    })?,
            )
        } else {
            None
        };

        // === DIRECT MODEL: raw model → backend stream bez flow ===
        // A plain model name (or an alias resolving to one) streams straight from
        // the backend (no flow, no PII sentence-buffering → token-level TTFT).
        // Only a Flow published as a model (or an alias resolving to one) takes
        // the flow-engine path below. An explicit FlowId selector (a picked flow)
        // always goes through the flow engine.
        if matches!(flow_selector, ChatFlowSelector::Auto)
            && !crate::routing::chat::model_resolves_to_flow(
                &self.catalog_snapshot(),
                &request.model,
            )
        {
            let executor = match self.executor() {
                Some(e) => e,
                None => {
                    if let Some(event) = compliance_event.as_ref() {
                        let _ = event.finish_failed("runtime_executor_not_wired");
                    }
                    return Err(crate::error::CoreError::InternalError {
                        message: "runtime executor not wired - direct model stream unavailable"
                            .to_string(),
                        source: None,
                    }
                    .into());
                }
            };
            let include_usage = request
                .stream_options
                .as_ref()
                .map(|so| so.include_usage)
                .unwrap_or(false);
            // Force a usage tail whenever token accounting must be audited even
            // if the client did not ask; ComplianceAuditStream strips that
            // content-free tail from client output when include_usage=false.
            let need_usage = include_usage || compliance_event.is_some();
            // Error mapping below must name the model the client asked for;
            // dispatch rewrites `model` onto the resolved target id.
            let requested_model = request.model.clone();
            let mut direct_req = request;
            if need_usage {
                direct_req.stream_options = Some(crate::api::openai::types::StreamOptions {
                    include_usage: true,
                });
            }
            // The record is the request as it is handed to the executor, with the
            // usage tail the audit forced above: that is what the model is asked
            // on every path that records. (An HTTP backend forces the same flag
            // again for its own accounting, one step further down.)
            let direct_run = crate::routing::direct_run::DirectRun::begin(
                &direct_req,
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
                user.clone(),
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
                exec_ctx.lineage.turn = context.turn.as_ref().map(|(turn, _)| turn.clone());
            }
            if let Some(record) = &direct_run {
                record.bind_attempt(&mut exec_ctx.lineage);
            }
            match executor.stream_chat(direct_req, &mut exec_ctx).await {
                Ok(stream) => {
                    let stream = match direct_run {
                        Some(run) => run.record_stream(stream),
                        None => stream,
                    };
                    let filtered: Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>> =
                        if let Some(event) = compliance_event {
                            Box::pin(ComplianceAuditStream::new(stream, event, include_usage))
                        } else {
                            stream
                        };
                    let metadata = crate::routing::RouteMetadata {
                        served_by_node: exec_ctx
                            .route_metadata
                            .served_by_node
                            .clone()
                            .unwrap_or_else(|| stream_node_name.clone()),
                        backend_type: "direct_stream".to_string(),
                        strategy_used: "direct".to_string(),
                        fallbacks_tried: exec_ctx.route_metadata.fallbacks_tried,
                        hop_count: 0,
                        latency_ms: Some(stream_start.elapsed().as_secs_f64() * 1000.0),
                        usage: None,
                        finish_reason: None,
                    };
                    return Ok(crate::routing::RouteResult {
                        response: filtered,
                        metadata,
                    });
                }
                Err(e) => {
                    if let Some(run) = direct_run {
                        run.finish_failed();
                    }
                    if let Some(event) = compliance_event.as_ref() {
                        let _ = event.finish_failed(&e.to_string());
                    }
                    return Err(
                        crate::routing::chat::executor_error_to_core(e, &requested_model).into(),
                    );
                }
            }
        }

        // === FLOW ENGINE: proba wykonania przez konfigurowalny flow ===
        if let Some(ref dispatcher) = self.flow_dispatcher {
            // What a person shows in the console is read once and never kept: the
            // durable store would leave it on disk and copy it to paired servers.
            let blobs = if origin == crate::flow_engine::dispatcher::FlowOrigin::Chat {
                dispatcher.frame_blobs()
            } else {
                dispatcher.blobs()
            };
            // Najpierw streamowa sciezka - tylko gdy flow ma edge from_port="stream".
            let (mut initial_stream, mut meta_stream) =
                crate::routing::build_initial_envelope_for_user(
                    &request,
                    user.clone(),
                    origin,
                    actor.clone(),
                    &blobs,
                )
                .await?;
            let held = HeldPicture::of(&initial_stream, &blobs);
            // Typed dashboard turns enter through ChatStreamRequest, independently
            // of the audio subscription. Both must identify the same speaker.
            if origin == crate::flow_engine::dispatcher::FlowOrigin::Chat
                && matches!(flow_selector, ChatFlowSelector::FlowId(_))
            {
                if let (Some(db), Some(user)) = (self.db.as_ref(), user.as_ref()) {
                    if let Some(assistant) =
                        crate::db::repository::get_user_assistant(db, &user.user_id)?
                    {
                        initial_stream.set_assistant(&assistant);
                    }
                }
            }
            if let Some((turn, reader)) =
                compliance_context.as_ref().and_then(|ctx| ctx.turn.as_ref())
            {
                turn.bind(&mut meta_stream);
                // A stopped answer ends its run at once, not with the next token.
                meta_stream.cancel_token = reader.child_token();
            }
            // A true entry point: a nested flow reaches the engine through the
            // runtime executor, which records nothing.
            if crate::routing::records_call(origin, compliance_context.as_ref()) {
                crate::routing::start_recording(
                    &mut meta_stream,
                    self.db.as_ref(),
                    compliance_context
                        .as_ref()
                        .and_then(|ctx| ctx.org_id.as_deref()),
                );
            }
            // Same identity and collection scope as the blocking path: an addon
            // stream searching without them would read the wrong space.
            crate::routing::apply_caller_scope(
                &mut initial_stream,
                &mut meta_stream,
                compliance_context.as_ref(),
            );
            if let Some(steps) = compliance_context
                .as_ref()
                .and_then(|ctx| ctx.flow_steps.as_ref())
            {
                if let Some(sink) = meta_stream.progress_sink.take() {
                    meta_stream.progress_sink = Some(steps.observe(sink));
                }
            }
            meta_stream.nested_in_run =
                crate::routing::made_inside_a_run(compliance_context.as_ref());
            // §3.4: seed the turn's correlation key with the session event's
            // request_id so per-call `llm` events in the flow link to this row.
            if let Some(handle) = compliance_event.as_ref() {
                initial_stream.meta.insert(
                    "correlation_id".into(),
                    serde_json::Value::String(handle.request_id().to_string()),
                );
                // §2.5 - the same value as a struct field, so the run's audit
                // link cannot be rewritten by a node that edits `meta`.
                meta_stream.correlation_id = Some(handle.request_id().to_string());
            }
            // Text chat never wants synthesized audio: a shared flow with a
            // `tts` node passes the LLM text through untouched.
            initial_stream.set_output_audio(false);
            // Disconnect bridge: ten sam cancel_token co w meta dostaje
            // CancelOnDropStream poniżej, więc gdy hyper droppuje SSE body
            // (klient się rozłączył), token zostaje cancelled i finalizer
            // executor'a zauważa to przez biased select! (R7 plan).
            let stream_cancel = meta_stream.cancel_token.clone();
            let dispatch_result = match &flow_selector {
                ChatFlowSelector::Auto => {
                    dispatcher
                        .try_dispatch_streaming(&request.model, "chat", initial_stream, meta_stream)
                        .await
                }
                ChatFlowSelector::FlowId(flow_id) => {
                    dispatcher
                        .dispatch_by_flow_id_streaming(
                            flow_id.clone(),
                            None,
                            initial_stream,
                            meta_stream,
                        )
                        .await
                }
            };
            match dispatch_result {
                Ok(stream_exec) => {
                    let model_for_stream = request.model.clone();
                    let include_usage = request
                        .stream_options
                        .as_ref()
                        .map(|so| so.include_usage)
                        .unwrap_or(false);
                    // Token accounting (AiGateway bump) potrzebuje realnego usage
                    // także gdy klient nie prosił o include_usage. Gdy compliance
                    // jest aktywne, wymuszamy wewnętrzny usage-tail; ComplianceAuditStream
                    // go zbierze i - jeśli klient nie prosił - nie przepuszcza dalej.
                    let need_usage = include_usage || compliance_event.is_some();
                    let citations = compliance_context
                        .as_ref()
                        .and_then(|ctx| ctx.flow_citations.clone());
                    let chunk_stream = envelope_stream_to_chunk_stream(
                        stream_exec,
                        model_for_stream,
                        need_usage,
                        citations,
                    );
                    // PII cleaning istnieje wyłącznie jako opcjonalny
                    // `pii_filter` node w jawnym user-defined flow (PII jest
                    // opt-in); direct execution i wire layer nie filtrują.
                    let filtered = chunk_stream;
                    let cancel_wrapped: std::pin::Pin<
                        Box<
                            dyn futures::Stream<
                                    Item = crate::error::Result<
                                        crate::api::openai::types::ChatCompletionChunk,
                                    >,
                                > + Send,
                        >,
                    > = Box::pin(crate::flow_engine::cancel_on_drop::CancelOnDropStream::new(
                        filtered,
                        stream_cancel,
                    ));
                    let filtered = cancel_wrapped.map(move |chunk| {
                        let _until_the_stream_ends = &held;
                        chunk
                    });
                    let filtered: std::pin::Pin<
                        Box<
                            dyn futures::Stream<
                                    Item = crate::error::Result<
                                        crate::api::openai::types::ChatCompletionChunk,
                                    >,
                                > + Send,
                        >,
                    > = if let Some(event) = compliance_event {
                        Box::pin(ComplianceAuditStream::new(
                            Box::pin(filtered),
                            event,
                            include_usage,
                        ))
                    } else {
                        Box::pin(filtered)
                    };
                    let metadata = crate::routing::RouteMetadata {
                        served_by_node: stream_node_name.clone(),
                        backend_type: "flow_engine_stream".to_string(),
                        strategy_used: "direct".to_string(),
                        fallbacks_tried: 0,
                        hop_count: 0,
                        latency_ms: Some(stream_start.elapsed().as_secs_f64() * 1000.0),
                        usage: None,
                        finish_reason: None,
                    };
                    return Ok(crate::routing::RouteResult {
                        response: filtered,
                        metadata,
                    });
                }
                Err(e) => {
                    if let Some(event) = compliance_event.as_ref() {
                        if let Err(audit_error) = event.finish_failed(&e.to_string()) {
                            tracing::warn!(
                                error = %audit_error,
                                "compliance AI audit stream failure capture failed"
                            );
                        }
                    }
                    return Err(crate::routing::dispatch_error_to_core(e, &request.model).into());
                }
            }
        }

        // Brak flow_dispatcher (DB-less router) i model klasyfikowany jako flow
        // → 500 (plain models obsłużone wyżej ścieżką direct stream).
        let _ = target_accepts_audio;
        let _ = stream_start;
        let _ = stream_node_name;
        if let Some(event) = compliance_event.as_ref() {
            if let Err(audit_error) = event.finish_failed("flow_dispatcher_not_wired") {
                tracing::warn!(
                    error = %audit_error,
                    "compliance AI audit stream failure capture failed"
                );
            }
        }
        Err(crate::error::CoreError::InternalError {
            message: "flow_dispatcher not wired (DB-less router) - chat streaming \
                      path requires Universal Flow Gateway"
                .to_string(),
            source: None,
        }
        .into())
    }
}

#[cfg(test)]
mod include_usage_tests {
    use super::*;
    use crate::api::openai::types::{ChatCompletionChunk, ChunkChoice, Delta, Usage};
    use futures::StreamExt;

    fn chunk_with_usage(text: &str, finish: bool, usage: Option<Usage>) -> ChatCompletionChunk {
        ChatCompletionChunk {
            id: "id1".into(),
            object: "chat.completion.chunk".into(),
            created: 0,
            model: "m".into(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: Delta {
                    role: None,
                    content: Some(text.into()),
                    reasoning_content: None,
                    tool_calls: None,
                },
                finish_reason: if finish { Some("stop".into()) } else { None },
                logprobs: None,
            }],
            system_fingerprint: None,
            audio: None,
            detected_intent: None,
            detected_tools: None,
            transcribed_text: None,
            speaker_id: None,
            speaker_name: None,
            usage,
            perf: None,
        }
    }

    /// include_usage=false strips usage z finish chunk'u (back compat).
    #[tokio::test]
    async fn split_false_strips_usage_from_finish_chunk() {
        let usage = Some(Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
        });
        let chunks = vec![
            Ok(chunk_with_usage("hello", false, None)),
            Ok(chunk_with_usage("", true, usage)),
        ];
        let inner = futures::stream::iter(chunks);
        let mut out = apply_include_usage_split(inner, false);
        let c1 = out.next().await.unwrap().unwrap();
        assert_eq!(c1.choices[0].delta.content.as_deref(), Some("hello"));
        assert!(c1.usage.is_none());
        let c2 = out.next().await.unwrap().unwrap();
        assert_eq!(c2.choices[0].finish_reason.as_deref(), Some("stop"));
        assert!(
            c2.usage.is_none(),
            "usage stripped when include_usage=false"
        );
        assert!(out.next().await.is_none());
    }

    /// include_usage=true splits finish chunk na regular finish + dodatkowy tail.
    #[tokio::test]
    async fn split_true_emits_tail_chunk_with_usage() {
        let usage = Some(Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
        });
        let chunks = vec![
            Ok(chunk_with_usage("hi", false, None)),
            Ok(chunk_with_usage("", true, usage.clone())),
        ];
        let inner = futures::stream::iter(chunks);
        let mut out = apply_include_usage_split(inner, true);
        // 1: regular content
        let c1 = out.next().await.unwrap().unwrap();
        assert_eq!(c1.choices[0].delta.content.as_deref(), Some("hi"));
        assert!(c1.usage.is_none());
        // 2: finish chunk z usage=None (split)
        let c2 = out.next().await.unwrap().unwrap();
        assert_eq!(c2.choices[0].finish_reason.as_deref(), Some("stop"));
        assert!(c2.usage.is_none());
        // 3: tail chunk z choices:[] + usage:Some
        let c3 = out.next().await.unwrap().unwrap();
        assert!(c3.choices.is_empty());
        assert_eq!(c3.usage.as_ref().unwrap().total_tokens, 15);
        assert!(out.next().await.is_none());
    }

    /// Brak usage na chunkach = wszystkie przepuszczone bez zmian.
    #[tokio::test]
    async fn split_passthrough_when_no_usage_stamped() {
        let chunks = vec![
            Ok(chunk_with_usage("a", false, None)),
            Ok(chunk_with_usage("", true, None)),
        ];
        let inner = futures::stream::iter(chunks);
        let collected: Vec<_> = apply_include_usage_split(inner, true)
            .collect::<Vec<_>>()
            .await;
        assert_eq!(collected.len(), 2);
    }
}

#[cfg(test)]
mod compliance_stream_tests {
    use super::*;
    use crate::api::openai::types::{
        ChatCompletionChunk, ChunkChoice, Delta, Message, MessageContent, Usage,
    };
    use crate::compliance::ai_gateway::AiGateway;
    use crate::db::migrations;
    use futures::StreamExt;
    use rusqlite::{params, Connection};
    use std::sync::Arc;

    fn db() -> crate::db::DbPool {
        let conn = Connection::open_in_memory().expect("baza testowa");
        migrations::run(&conn).expect("migracje");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn chunk(text: &str, usage: Option<Usage>) -> ChatCompletionChunk {
        ChatCompletionChunk {
            id: "stream-1".to_string(),
            object: "chat.completion.chunk".to_string(),
            created: 1,
            model: "bielik".to_string(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: Delta {
                    role: None,
                    content: if text.is_empty() {
                        None
                    } else {
                        Some(text.to_string())
                    },
                    reasoning_content: None,
                    tool_calls: None,
                },
                finish_reason: None,
                logprobs: None,
            }],
            system_fingerprint: None,
            audio: None,
            detected_intent: None,
            detected_tools: None,
            transcribed_text: None,
            speaker_id: None,
            speaker_name: None,
            usage,
            perf: None,
        }
    }

    /// The user gets every word and the call is booked with its real tokens,
    /// while the database keeps the fact of the call without its content.
    #[tokio::test]
    async fn a_streamed_answer_reaches_the_user_whole_and_the_database_only_redacted() {
        const MODEL: &str = "redacted-stream-chat";
        const PROMPT: &str = "pytanie-7f3a91";
        const ANSWER: [&str; 2] = ["pierwsza-5d0e42 ", "druga-c81b77"];
        let db = db();
        let gateway = AiGateway::new(db.clone(), "node-test", true);
        let request = ChatCompletionRequest {
            reasoning_effort: None,
            modalities: None,
            audio: None,
            model: MODEL.to_string(),
            messages: vec![Message {
                role: "user".to_string(),
                content: Some(MessageContent::Text(PROMPT.to_string())),
                ..Default::default()
            }],
            temperature: None,
            max_tokens: None,
            top_p: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop: None,
            stream: true,
            stream_options: None,
            user: None,
            response_format: None,
            tools: None,
            tool_choice: None,
            n: None,
            memory_options: None,
            audio_input: None,
            extra: Default::default(),
        };
        let handle = gateway
            .start_chat_event(&request, None, None)
            .expect("start event");
        let event_id = handle.event_id().to_string();
        let usage = Usage {
            prompt_tokens: 4,
            completion_tokens: 6,
            total_tokens: 10,
        };
        let inner = futures::stream::iter(vec![
            Ok(chunk(ANSWER[0], None)),
            Ok(chunk(ANSWER[1], Some(usage))),
        ]);
        let mut stream = ComplianceAuditStream::new(Box::pin(inner), handle, true);
        let mut delivered = String::new();
        let mut reported = None;
        while let Some(chunk) = stream.next().await.transpose().expect("stream chunk") {
            for choice in &chunk.choices {
                delivered.push_str(choice.delta.content.as_deref().unwrap_or_default());
            }
            reported = chunk.usage.or(reported);
        }
        assert_eq!(delivered, ANSWER.concat());
        assert_eq!(reported.expect("usage for the user").total_tokens, 10);
        let booked: Vec<_> = crate::services::runtime::token_usage_cache::global()
            .pending_deltas_snapshot()
            .into_iter()
            .filter(|(key, _)| key.model_id == MODEL)
            .map(|(_, used)| {
                (
                    used.prompt_tokens,
                    used.completion_tokens,
                    used.request_count,
                )
            })
            .collect();
        assert_eq!(booked, [(4, 6, 1)]);

        let conn = db.read().expect("db lock");
        let payloads = conn
            .prepare(
                "SELECT payload_kind, content_text, content_redacted, token_count
                 FROM compliance_ai_payloads WHERE event_id = ?1 ORDER BY payload_kind",
            )
            .unwrap()
            .query_map(params![&event_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<(String, String, bool, Option<i64>)>>>()
            .expect("payloads");
        assert_eq!(
            payloads,
            [
                ("prompt".to_string(), "[protected]".to_string(), true, None),
                (
                    "response".to_string(),
                    "[protected]".to_string(),
                    true,
                    Some(6)
                ),
            ]
        );
        let status: String = conn
            .query_row(
                "SELECT status FROM compliance_ai_events WHERE event_id = ?1",
                params![&event_id],
                |row| row.get(0),
            )
            .expect("event status");

        assert_eq!(status, "success");
        assert_stored_nowhere(&conn, &[PROMPT, ANSWER[0].trim_end(), ANSWER[1]]);
    }

    /// Reads every row of the database, so content kept in any table fails the test. A virtual
    /// table is read through the ordinary tables that hold its data.
    fn assert_stored_nowhere(conn: &Connection, texts: &[&str]) {
        let tables = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND sql NOT LIKE 'CREATE VIRTUAL%'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap();
        assert!(tables.iter().any(|table| table == "compliance_ai_payloads"));
        for table in tables {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for column in 0..columns {
                    let value = row.get_ref(column).unwrap();
                    let (rusqlite::types::ValueRef::Text(bytes)
                    | rusqlite::types::ValueRef::Blob(bytes)) = value
                    else {
                        continue;
                    };
                    let stored = String::from_utf8_lossy(bytes);
                    for text in texts {
                        assert!(!stored.contains(text), "{table} keeps {text:?}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod flow_citations_tests {
    use super::*;
    use crate::flow_engine::envelope::{
        EnvelopeDelta, FinishReason, FlowEnvelope, FlowExecutionOutcome, LlmStreamChunk, TokenUsage,
    };
    use crate::flow_engine::executor::StreamingExecution;
    use futures::StreamExt;
    use serde_json::json;
    use std::sync::Arc;

    /// A run streaming one delta whose outcome arrives only after the stream
    /// has ended, as the finalizer of a real run does.
    fn execution(final_meta: Option<serde_json::Value>) -> StreamingExecution {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut final_envelope = FlowEnvelope::empty();
        if let Some(citations) = final_meta {
            final_envelope
                .meta
                .insert("rag_citations".into(), citations);
        }
        let outcome = FlowExecutionOutcome {
            final_envelope,
            trace: Vec::new(),
            usage: TokenUsage::default(),
            model: None,
            perf: None,
            finish_reason: FinishReason::Stop,
            total_latency_ms: 0,
            error: None,
        };
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let _ = tx.send(outcome);
        });
        StreamingExecution {
            stream: futures::stream::iter(vec![Ok(EnvelopeDelta::Llm(LlmStreamChunk {
                text_delta: "odpowiedź [F1]".into(),
                ..Default::default()
            }))])
            .boxed(),
            outcome: rx,
            producer_input: Arc::new(FlowEnvelope::empty()),
        }
    }

    /// Whatever the usage mode, the citations are in the sink by the time the
    /// stream has ended: the addon pump reads them right after its last item.
    #[tokio::test]
    async fn citations_are_published_before_the_stream_ends() {
        let given = json!([{"doc_id": "d1", "chunk_index": 0, "text": "t"}]);
        for include_usage in [false, true] {
            let sink = crate::routing::FlowCitations::new();
            let mut stream = envelope_stream_to_chunk_stream(
                execution(Some(given.clone())),
                "core:rag-agentic".into(),
                include_usage,
                Some(sink.clone()),
            );
            let mut text = String::new();
            while let Some(item) = stream.next().await {
                let chunk = item.expect("chunk");
                if let Some(choice) = chunk.choices.first() {
                    text.push_str(choice.delta.content.as_deref().unwrap_or(""));
                }
            }
            assert_eq!(text, "odpowiedź [F1]", "include_usage={include_usage}");
            assert_eq!(
                sink.take(),
                Some(given.clone()),
                "include_usage={include_usage}"
            );
        }
    }

    /// The status is out by the time an answer is refused, so the client learns the cause only
    /// from the error in the stream: its code, never what a step or a backend said.
    #[tokio::test]
    async fn a_refused_answer_ends_the_stream_with_the_code_of_the_refusal() {
        use crate::api::openai::server::stream_error_message;
        use crate::services::runtime::executor::ExecutorError;
        for include_usage in [false, true] {
            let mut run = execution(None);
            let refusal = ExecutorError::Protection("malformed_marker").into_anyhow();
            run.stream = futures::stream::iter(vec![Err(refusal.context("step 'llm'"))]).boxed();
            let mut items: Vec<_> =
                envelope_stream_to_chunk_stream(run, "m".into(), include_usage, None)
                    .collect()
                    .await;
            assert_eq!(items.len(), 1, "include_usage={include_usage}");
            let error = items.pop().unwrap().unwrap_err();
            assert_eq!(
                stream_error_message(&error),
                "data_protection.malformed_marker",
                "include_usage={include_usage}"
            );
        }
    }

    /// A flow that is no search flow leaves the sink empty, and a caller that
    /// asked for no citations gets an unchanged stream.
    #[tokio::test]
    async fn a_run_without_citations_publishes_nothing() {
        let sink = crate::routing::FlowCitations::new();
        let stream =
            envelope_stream_to_chunk_stream(execution(None), "m".into(), true, Some(sink.clone()));
        assert!(stream
            .collect::<Vec<_>>()
            .await
            .iter()
            .all(|item| item.is_ok()));
        assert_eq!(sink.take(), None);

        let stream = envelope_stream_to_chunk_stream(
            execution(Some(json!([{"doc_id": "d1"}]))),
            "m".into(),
            false,
            None,
        );
        assert_eq!(stream.collect::<Vec<_>>().await.len(), 1);
    }
}
