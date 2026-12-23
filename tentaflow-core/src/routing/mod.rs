// =============================================================================
// Plik: routing/mod.rs
// Opis: Logika routingu - rozwiazywanie aliasow, kierowanie zapytan do backendow.
//       Eksportuje wszystkie podmoduly routera.
// =============================================================================

pub mod audio_stream;
pub mod chat;
pub mod direct_run;
pub mod chat_template;
pub mod gemma_tools;
pub mod documents;
pub mod embeddings;
pub mod live_metrics;
pub mod middleware;
pub mod router;
pub mod stream_helpers;
pub mod streaming;
pub mod stt;
pub mod transcript_store;
pub mod tts;
pub mod video_pipeline;

// Re-eksporty publicznych typow
pub use middleware::{ResolvedRoute, RouteMetadata, RouteResult};

/// Stage 3d-0b-final: mapowanie typed `DispatchError` → `CoreError`.
/// Plan v1.5: `Denied` → 404 (nie ujawniamy istnienia modelu klientom
/// bez ACL); `Overloaded` → 429 (`CoreError::Overloaded`, the edge adds
/// `Retry-After`); `TimedOut` → 504; pozostałe → 500 z czytelnym message.
pub(crate) fn dispatch_error_to_core(
    err: crate::flow_engine::dispatcher::DispatchError,
    model: &str,
) -> crate::error::CoreError {
    use crate::flow_engine::dispatcher::DispatchError;
    match err {
        DispatchError::Protection(reason) => crate::error::CoreError::DataProtection { reason },
        DispatchError::Denied { .. } => crate::error::CoreError::NoRight {
            model_name: model.to_string(),
        },
        DispatchError::CompileFailed { flow_id, msg } => crate::error::CoreError::InternalError {
            message: format!("flow {flow_id} compile failed: {msg}"),
            source: None,
        },
        changed @ DispatchError::GraphChanged { .. } => crate::error::CoreError::InternalError {
            message: changed.to_string(),
            source: None,
        },
        DispatchError::Unsupported {
            service_type,
            model,
        } => crate::error::CoreError::InternalError {
            message: format!(
                "direct dispatch unsupported for service_type='{service_type}', model='{model}'"
            ),
            source: None,
        },
        DispatchError::Internal(msg) => crate::error::CoreError::InternalError {
            message: format!("flow dispatch: {msg}"),
            source: None,
        },
        DispatchError::SttServiceUnavailable => crate::error::CoreError::SttServiceUnavailable,
        DispatchError::RightsUnreadable => crate::error::CoreError::RightsUnreadable,
        DispatchError::QuotaExceeded(message) => {
            crate::error::CoreError::RateLimitExceeded { message }
        }
        DispatchError::Overloaded {
            reason,
            retry_after_ms,
        } => crate::error::CoreError::Overloaded {
            reason: reason.code().to_string(),
            retry_after_ms,
        },
        DispatchError::BackendBusy { retry_after_ms } => crate::error::CoreError::BackendBusy {
            backend: "model service of a flow node".to_string(),
            retry_after_ms,
        },
        DispatchError::TimedOut {
            flow_id,
            timeout_ms,
        } => crate::error::CoreError::Timeout {
            backend_url: format!("flow {flow_id}"),
            timeout_ms,
        },
    }
}
pub use router::{
    BackendMetric, DiarizedSpeaker, Router, RouterMetrics, SpeakerIdentifyResult,
    SttWithDiarization, VoiceInfo,
};

use crate::api::openai::types::{
    ChatCompletionRequest, ChatCompletionResponse, ContentPart, Message, MessageContent,
};
use crate::error::Result;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin, FlowRequestMeta};
use crate::flow_engine::envelope::{ChatMessage, ChatRole, FlowEnvelope, FlowValue};
use sha2::{Digest, Sha256};

/// Whether a model call that reaches the router is recorded on the Events log.
/// Every AI entry point is (chat, `/v1`, addons, dashboard helpers, the curator);
/// mesh forwards a call already recorded on the node that originated it, and a
/// bus run records itself through the reactor.
pub(crate) fn records_runs(origin: FlowOrigin) -> bool {
    !matches!(origin, FlowOrigin::Mesh | FlowOrigin::Bus)
}

/// Whether the call is made from inside a flow run that is executing (an addon
/// block lent to it): such a call takes no SLA slot of its own, for the same
/// reason it is not recorded as a run of its own.
pub(crate) fn made_inside_a_run(
    context: Option<&crate::compliance::ai_gateway::AiGatewayContext>,
) -> bool {
    context.is_some_and(|ctx| ctx.parent_run.is_some())
}

/// [`records_runs`], and the call is not made on behalf of a run that is on the
/// log already (an addon block inside a flow). A nested call's content belongs to
/// the run that made it, and a call nested in a bus run is a bus call.
pub(crate) fn records_call(
    origin: FlowOrigin,
    context: Option<&crate::compliance::ai_gateway::AiGatewayContext>,
) -> bool {
    records_runs(origin) && !made_inside_a_run(context)
}

/// Puts a run on the Events log under a server-minted scope and settles the
/// organisation it is filed under: the caller's own, then the one the addon
/// gateway context names, then the organisation of a user who belongs to
/// exactly one. A user in several organisations with none named is not guessed
/// at: the run is stored without one. Called only at the true entry points, so
/// a flow nested inside a recorded run is never recorded a second time.
pub(crate) fn start_recording(
    meta: &mut FlowRequestMeta,
    db: Option<&crate::db::DbPool>,
    org_hint: Option<&str>,
) {
    meta.record_to_event_log();
    if meta.org_id.is_none() {
        meta.org_id = org_hint.map(str::to_string);
    }
    if meta.org_id.is_none() {
        let user_id = meta.user_id.as_deref().or(meta.actor_user_id.as_deref());
        if let (Some(db), Some(user_id)) = (db, user_id) {
            if let Ok(memberships) = crate::services::org::repo::list_memberships_for_user(db, user_id)
            {
                if let [(org, _)] = memberships.as_slice() {
                    meta.org_id = Some(org.org_id.clone());
                }
            }
        }
    }
}

/// Carries the calling addon's identity and its call options into a flow run,
/// on the blocking and the streaming chat path alike: the `vector` / `store`
/// nodes take their space from `meta.addon_id` and filter by
/// `envelope.meta["collection_id"]`, so a path that skipped this would search
/// the wrong space, or the whole instance instead of one collection.
///
/// A flow started on behalf of a run is part of that run's work: it keeps the
/// run's evidence and the restriction on the documents the run has read.
///
/// Nothing here comes from the addon's own words: `AiGatewayContext` is filled
/// only by Core - `addon_id` / `org_id` from the host-verified addon state, and
/// `flow_meta` from the `llm` host functions' allowlist (`collection_id`,
/// `top_k`). An identity the run already carries (an authenticated user's
/// organisation) is kept, and a key the request seeded wins over a flow
/// option, so the context can fill gaps but never replace what Core set.
pub(crate) fn apply_caller_scope(
    initial: &mut FlowEnvelope,
    meta: &mut FlowRequestMeta,
    context: Option<&crate::compliance::ai_gateway::AiGatewayContext>,
) {
    let Some(ctx) = context else {
        return;
    };
    if meta.addon_id.is_none() {
        meta.addon_id = ctx.addon_id.clone();
    }
    if meta.org_id.is_none() {
        meta.org_id = ctx.org_id.clone();
    }
    meta.run_recorded = ctx.run_recorded.clone();
    if let Some(work) = ctx.parent_run.as_ref().and_then(|parent| parent.work()) {
        if let Some(documents) = &work.documents {
            meta.settle = std::sync::Arc::new(documents.for_run());
        }
        *meta.settle.lineage.lock() = work.lineage.clone();
    }
    if let Some(caller) = &ctx.caller {
        caller.mark(&mut meta.settle.lineage.lock());
    }
    meta.settle.lineage.lock().files.extend(&ctx.attachments);
    for (key, value) in &ctx.flow_meta {
        initial
            .meta
            .entry(key.clone())
            .or_insert_with(|| value.clone());
    }
}

/// Called once for every step (block) of a flow run that settles, so a caller
/// waiting on a stream can tell a run still working through its blocks
/// (retrieval, rerank, a research agent) from one that hangs. Only Core
/// creates it: the addon `llm` stream host function, for a stream that may be
/// bound to a panel.
#[derive(Clone)]
pub struct FlowSteps(std::sync::Arc<dyn Fn() + Send + Sync>);

impl FlowSteps {
    pub fn new(on_step: impl Fn() + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(on_step))
    }

    /// Wraps the run's progress sink so every settled step also calls this.
    /// Only an existing sink is wrapped: a run without one is one nothing may
    /// record, and a sink's presence is what puts a run on the Events log.
    pub(crate) fn observe(
        &self,
        inner: std::sync::Arc<dyn crate::flow_engine::dispatchers::progress::ProgressSink>,
    ) -> std::sync::Arc<dyn crate::flow_engine::dispatchers::progress::ProgressSink> {
        std::sync::Arc::new(StepWatch {
            inner,
            steps: self.clone(),
        })
    }
}

impl std::fmt::Debug for FlowSteps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FlowSteps")
    }
}

/// The run's own sink, unchanged, plus a call per settled step.
struct StepWatch {
    inner: std::sync::Arc<dyn crate::flow_engine::dispatchers::progress::ProgressSink>,
    steps: FlowSteps,
}

impl crate::flow_engine::dispatchers::progress::ProgressSink for StepWatch {
    fn emit(&self, scope: &str, event: crate::flow_engine::dispatchers::progress::ProgressEvent) {
        if matches!(
            event,
            crate::flow_engine::dispatchers::progress::ProgressEvent::NodeFinished { .. }
        ) {
            (self.steps.0)();
        }
        self.inner.emit(scope, event);
    }

    fn wants_io(&self) -> bool {
        self.inner.wants_io()
    }
}

/// The citations of the flow run that answered a streamed chat call, handed
/// back to the caller that asked for them. A blocking caller gets them inside
/// the answer (`output` node, `{answer, citations}`), but a stream carries only
/// text deltas, and the citations exist only once the run has finished. The
/// streaming router fills this before the stream ends, so a caller that read
/// the stream to its end finds them here.
///
/// Only Core creates it (the addon `llm` stream host function puts one into
/// its `AiGatewayContext`); nothing an addon sends can fill or read it.
#[derive(Debug, Clone, Default)]
pub struct FlowCitations(std::sync::Arc<parking_lot::Mutex<Option<serde_json::Value>>>);

impl FlowCitations {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps `meta["rag_citations"]` of a finished run when it is a list,
    /// an empty one included: an answer given no fragment still has its
    /// references checked against that empty list.
    pub(crate) fn publish(&self, meta: &std::collections::BTreeMap<String, serde_json::Value>) {
        if let Some(citations) = meta
            .get(crate::flow_engine::node_adapters::tool_exec::RAG_CITATIONS_META)
            .filter(|v| v.is_array())
        {
            *self.0.lock() = Some(citations.clone());
        }
    }

    /// The citations of the run, once; `None` when the run named none (a plain
    /// model, a flow that is not a search) or has not finished.
    pub fn take(&self) -> Option<serde_json::Value> {
        self.0.lock().take()
    }
}

/// Buduje seed envelope + per-request meta z `ChatCompletionRequest`. Trigger
/// adapter konsumuje envelope (model + messages + payload), dispatcher
/// wzbogaca meta o user_id/role gdy ACL'em chroniony.
pub(crate) async fn build_initial_envelope_for_user(
    request: &ChatCompletionRequest,
    user: Option<crate::auth::acl::UserContext>,
    origin: FlowOrigin,
    actor: FlowActor,
    blobs: &std::sync::Arc<dyn crate::flow_engine::blob_store::BlobStore>,
) -> Result<(FlowEnvelope, FlowRequestMeta)> {
    let (envelope, mut meta) =
        build_initial_envelope_inner(request, origin, actor, blobs.as_ref()).await?;
    if let Some(user) = user {
        meta.act_for(user);
    }
    if meta.origin == FlowOrigin::Api {
        let caller_session = meta.session_id.take();
        meta.session_id = caller_session
            .as_deref()
            .and_then(|caller| mint_api_session_id(&meta, caller));
    }
    Ok((envelope, meta))
}

/// Stored messages, delegated results and Events rows are reached by session id,
/// and on `/v1` the request body names it. Every one of those stores checks the
/// owner by itself; the key is minted from the authenticated principal plus the
/// caller's name on top of that, so a foreign session has no address a caller
/// can type while the caller still chooses its own session names. `None` means
/// "this request has no conversation memory", which is the safe reading of "no
/// identity" - an unowned shared bucket is the same defect one level down.
fn mint_api_session_id(meta: &FlowRequestMeta, caller_session: &str) -> Option<String> {
    // Strongest identity available, in order: the authenticated user, the user
    // an API key resolved to, then the key itself - a service key has no human
    // behind it but is still a distinct principal, so it keeps its memory
    // instead of losing it. All three come from the server-minted
    // `FlowRequestMeta`, never from the request body or a header.
    let identity = meta
        .user_id
        .as_deref()
        .or(meta.actor_user_id.as_deref())
        .or(meta.actor_id.as_deref())?;

    // Length-prefixed framing, because a plain `identity:caller` join is not
    // injective: ("a", "b:c") and ("a:b", "c") would mint one key and hand two
    // principals the same conversation - the very collision this exists to
    // prevent.
    let mut hasher = Sha256::new();
    hasher.update(SESSION_KEY_DOMAIN);
    hasher.update((identity.len() as u64).to_le_bytes());
    hasher.update(identity.as_bytes());
    hasher.update((caller_session.len() as u64).to_le_bytes());
    hasher.update(caller_session.as_bytes());
    Some(format!("v1s-{}", hex::encode(hasher.finalize())))
}

/// Domain separator: keeps these digests from ever colliding with another
/// SHA-256 of the same bytes used elsewhere for a different purpose.
const SESSION_KEY_DOMAIN: &[u8] = b"tentaflow/v1-session/1";

async fn build_initial_envelope_inner(
    request: &ChatCompletionRequest,
    origin: FlowOrigin,
    actor: FlowActor,
    blobs: &dyn crate::flow_engine::blob_store::BlobStore,
) -> Result<(FlowEnvelope, FlowRequestMeta)> {
    let mut env = FlowEnvelope::empty();
    // Empty request.model stays OUT of meta: the dashboard sends no model for
    // an explicitly selected flow, and an empty seed here would let an llm
    // node without a pinned model silently dispatch to "" (or, historically,
    // to whatever model the client defaulted to). Missing model must surface
    // as the adapter's hard "llm adapter: no model" error instead.
    if !request.model.is_empty() {
        env.meta.insert(
            "model".into(),
            serde_json::Value::String(request.model.clone()),
        );
    }

    // Etap 2: request seed params trafiają do envelope.meta. LlmNodeAdapter
    // czyta je przez fallback `node.config -> envelope.meta`, więc operator
    // może override'ować temperature etc. w node config flow, a brak override
    // = użyj wartości z requestu.
    if let Some(t) = request.temperature {
        if let Some(num) = serde_json::Number::from_f64(t as f64) {
            env.meta
                .insert("temperature".into(), serde_json::Value::Number(num));
        }
    }
    if let Some(mt) = request.max_tokens {
        env.meta
            .insert("max_tokens".into(), serde_json::Value::Number(mt.into()));
    }
    if let Some(tp) = request.top_p {
        if let Some(num) = serde_json::Number::from_f64(tp as f64) {
            env.meta
                .insert("top_p".into(), serde_json::Value::Number(num));
        }
    }
    if let Some(fp) = request.frequency_penalty {
        if let Some(num) = serde_json::Number::from_f64(fp as f64) {
            env.meta
                .insert("frequency_penalty".into(), serde_json::Value::Number(num));
        }
    }
    if let Some(pp) = request.presence_penalty {
        if let Some(num) = serde_json::Number::from_f64(pp as f64) {
            env.meta
                .insert("presence_penalty".into(), serde_json::Value::Number(num));
        }
    }

    // Etap 3b: detect image w ostatniej user message (Parts z ImageUrl).
    // Decode data URL → BlobStore.put → payload = FlowValue::Image. Bez
    // image fallback do payload Text per pre-3b zachowanie. HTTP/HTTPS
    // image URLs odrzucone z InvalidRequest (3b nie robi fetch).
    let mut found_image: Option<(crate::flow_engine::blob_store::BlobRef, String)> = None;
    if let Some(last_user) = request.messages.iter().rev().find(|m| m.role == "user") {
        if let Some(MessageContent::Parts(parts)) = &last_user.content {
            for p in parts {
                if let ContentPart::ImageUrl { image_url } = p {
                    let (bytes, mime) = decode_data_url(&image_url.url)?;
                    let blob_ref = blobs.put(bytes, &mime).await.map_err(|e| {
                        crate::error::CoreError::InternalError {
                            message: format!("blob put for image: {e}"),
                            source: None,
                        }
                    })?;
                    found_image = Some((blob_ref, mime));
                    break;
                }
            }
        }
    }

    if let Some((blob_ref, mime)) = found_image {
        env.payload = FlowValue::Image {
            blob_ref,
            mime,
            dims: None,
        };
    } else {
        let payload_text = request
            .messages
            .last()
            .and_then(|m| m.content.as_ref())
            .map(message_content_to_text)
            .unwrap_or_default();
        if !payload_text.is_empty() {
            env.payload = FlowValue::Text(payload_text);
        }
    }

    env.context.messages = request
        .messages
        .iter()
        .filter_map(message_to_chat_message)
        .collect();
    // A picture sent without a word is in the payload; what is left of its
    // message is an empty one, which chat templates refuse.
    if matches!(env.payload, FlowValue::Image { .. })
        && env.context.messages.last().is_some_and(|message| {
            message.role == ChatRole::User && message.text_or_default().trim().is_empty()
        })
    {
        env.context.messages.pop();
    }

    if request.audio_input.is_some() {
        // R4.B: audio chat path. Stage 1d zapisuje sygnał w meta - pełny
        // multimodal trigger (Audio payload via BlobStore) wraca w stage 2.
        env.meta
            .insert("has_audio_input".into(), serde_json::Value::Bool(true));
    }

    let mut meta = FlowRequestMeta::new(uuid::Uuid::new_v4().to_string(), origin, actor);
    if let Some(opts) = request.memory_options.as_ref() {
        meta.session_id = opts.session_id.clone();
        if let Some(person_id) = &opts.person_id {
            env.meta.insert(
                "person_id".into(),
                serde_json::Value::String(person_id.clone()),
            );
        }
        if let Some(name) = &opts.speaker_name {
            env.meta.insert(
                "speaker_name".into(),
                serde_json::Value::String(name.clone()),
            );
        }
        if let Some(conf) = opts.speaker_confidence {
            if let Some(num) = serde_json::Number::from_f64(conf as f64) {
                env.meta
                    .insert("speaker_confidence".into(), serde_json::Value::Number(num));
            }
        }
    }

    Ok((env, meta))
}

/// Etap 3b: parsuje OpenAI `image_url.url` jako `data:<mime>;base64,<...>`.
/// Zwraca `(bytes, mime)` po sukcesie, `Err(InvalidRequest)` dla:
/// - `http://` lub `https://` URLs (3b nie robi fetch - klient encoduje
///   po swojej stronie).
/// - innych formatów (file://, blob:, broken data URL).
pub fn decode_data_url(url: &str) -> Result<(Vec<u8>, String)> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Err(crate::error::CoreError::InvalidRequest {
            message: "image_url.url must be a base64 data URL - HTTP/HTTPS \
                      image URLs are not supported in this stage. Encode the \
                      image client-side as data:<mime>;base64,..."
                .to_string(),
            details: None,
        }
        .into());
    }
    if !url.starts_with("data:") {
        return Err(crate::error::CoreError::InvalidRequest {
            message: "image_url.url must be a data URL (data:<mime>;base64,...)".to_string(),
            details: None,
        }
        .into());
    }
    // data:image/jpeg;base64,<...>
    let body = &url[5..]; // skip "data:"
    let (header, b64) =
        body.split_once(',')
            .ok_or_else(|| crate::error::CoreError::InvalidRequest {
                message: "data URL missing comma separator".to_string(),
                details: None,
            })?;
    let mime = match header.split(';').next() {
        Some(m) if !m.is_empty() => m.to_string(),
        _ => {
            return Err(crate::error::CoreError::InvalidRequest {
                message: "data URL missing mime type".to_string(),
                details: None,
            }
            .into());
        }
    };
    if !header.contains("base64") {
        return Err(crate::error::CoreError::InvalidRequest {
            message: "only base64-encoded data URLs are supported".to_string(),
            details: None,
        }
        .into());
    }
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| crate::error::CoreError::InvalidRequest {
            message: format!("base64 decode failed: {e}"),
            details: None,
        })?;
    Ok((bytes, mime))
}

fn message_content_to_text(content: &MessageContent) -> String {
    match content {
        MessageContent::Text(t) => t.clone(),
        MessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|p| {
                if let ContentPart::Text { text } = p {
                    Some(text.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn message_to_chat_message(m: &Message) -> Option<ChatMessage> {
    let role = match m.role.as_str() {
        "system" => ChatRole::System,
        "user" => ChatRole::User,
        "assistant" => ChatRole::Assistant,
        "tool" => ChatRole::Tool,
        _ => return None,
    };
    use crate::flow_engine::envelope::ChatMessageContent;
    let content = match m.content.as_ref() {
        Some(MessageContent::Text(t)) => ChatMessageContent::Text(t.clone()),
        Some(MessageContent::Parts(_parts)) => {
            // Etap 3b: zostawiamy tylko text parts. ImageUrl ekstraktowany
            // do payload w build_initial_envelope_inner (raz, przy pierwszym
            // image w ostatniej user message). Tu nie próbujemy ich
            // zachować, bo wymagałoby to async (BlobStore.put per part).
            // Vision flow widzi obraz przez payload + tekst pytania przez
            // resolve_prompt scanning ostatniej message text part.
            let text: String = _parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Text { text } => Some(text.clone()),
                    ContentPart::ImageUrl { .. } | ContentPart::InputAudio { .. } => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            ChatMessageContent::Text(text)
        }
        None => ChatMessageContent::Text(String::new()),
    };
    Some(ChatMessage {
        role,
        content,
        reasoning_content: m.reasoning_content.clone(),
        name: m.name.clone(),
        tool_call_id: m.tool_call_id.clone(),
        // Inbound history replay: an external tool loop resends the assistant
        // message that requested the calls - dropping them here would break
        // the call/result pairing the backend validates.
        tool_calls: m.tool_calls.as_ref().map(|tcs| {
            tcs.iter()
                .map(|tc| crate::flow_engine::envelope::LlmToolCall {
                    id: tc.id.clone(),
                    name: tc.function.name.clone(),
                    arguments: tc.function.arguments.clone(),
                })
                .collect()
        }),
    })
}

/// Konwertuje OpenAI messages na protocol messages (rola + tekst).
///
/// The wire message has no `tool_calls` / `tool_call_id`, so a tool exchange
/// is written out in the prompt-mode convention the peer's model was already
/// told to use (`<tool_call>` blocks, see `tool_calling::render_tools_section`)
/// instead of being dropped: a bare `role: "tool"` without its id is rejected
/// by strict OpenAI-compatible backends (DeepSeek: "missing field
/// `tool_call_id`"), and an assistant turn stripped of its calls leaves the
/// following results unexplained.
pub(crate) fn openai_messages_to_protocol(
    messages: &[crate::api::openai::types::Message],
) -> Vec<tentaflow_protocol::Message> {
    messages
        .iter()
        .map(|m| {
            let mut content = match &m.content {
                Some(MessageContent::Text(text)) => text.clone(),
                Some(MessageContent::Parts(parts)) => parts
                    .iter()
                    .filter_map(|part| {
                        if let ContentPart::Text { text } = part {
                            Some(text.clone())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(""),
                None => String::new(),
            };
            for call in m.tool_calls.iter().flatten() {
                let arguments = serde_json::from_str::<serde_json::Value>(&call.function.arguments)
                    .unwrap_or_else(|_| serde_json::Value::String(call.function.arguments.clone()));
                let block = serde_json::json!({
                    "name": call.function.name,
                    "arguments": arguments,
                });
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&format!("<tool_call>{block}</tool_call>"));
            }
            let role = if m.role == "tool" {
                content = format!("<tool_response>\n{content}\n</tool_response>");
                "user".to_string()
            } else {
                m.role.clone()
            };
            tentaflow_protocol::Message {
                role,
                content,
                reasoning_content: m.reasoning_content.clone(),
            }
        })
        .collect()
}

/// Czy którakolwiek wiadomość niesie obraz (request vision/multimodal). Decyduje
/// czy MeshForward ma iść jako `ModelPayload::Vision` (niesie obrazy) zamiast
/// `Completion` (tekst-only) - bez tego obraz gubi się na hopie mesh.
pub(crate) fn messages_have_image(messages: &[crate::api::openai::types::Message]) -> bool {
    messages.iter().any(|m| {
        matches!(
            &m.content,
            Some(MessageContent::Parts(parts))
                if parts.iter().any(|p| matches!(p, ContentPart::ImageUrl { .. }))
        )
    })
}

/// Konwertuje OpenAI messages na protocol `VisionMessage` (tekst + obrazy
/// ZACHOWANE). Lustro `openai_messages_to_protocol`, ale dla ścieżki vision -
/// CompletionPayload niesie tylko tekst, więc multimodal idzie przez VisionPayload.
pub(crate) fn openai_messages_to_vision(
    messages: &[crate::api::openai::types::Message],
) -> Vec<tentaflow_protocol::VisionMessage> {
    messages
        .iter()
        .map(|m| {
            let content: Vec<tentaflow_protocol::VisionContentPart> = match &m.content {
                Some(MessageContent::Text(text)) => {
                    vec![tentaflow_protocol::VisionContentPart::Text { text: text.clone() }]
                }
                Some(MessageContent::Parts(parts)) => parts
                    .iter()
                    .filter_map(|part| match part {
                        ContentPart::Text { text } => {
                            Some(tentaflow_protocol::VisionContentPart::Text { text: text.clone() })
                        }
                        ContentPart::ImageUrl { image_url } => {
                            Some(tentaflow_protocol::VisionContentPart::ImageUrl {
                                url: image_url.url.clone(),
                                detail: image_url.detail.clone(),
                            })
                        }
                        // The vision wire has no audio part and inventing one
                        // would be a protocol change; a vision route simply
                        // carries no sound.
                        ContentPart::InputAudio { .. } => None,
                    })
                    .collect(),
                None => Vec::new(),
            };
            tentaflow_protocol::VisionMessage {
                role: m.role.clone(),
                content,
            }
        })
        .collect()
}

/// Wyciaga tekst z pierwszego choice w ChatCompletionResponse.
pub(crate) fn extract_response_text(response: &ChatCompletionResponse) -> String {
    response
        .choices
        .first()
        .and_then(|c| c.message.content.as_ref())
        .map(|content| match content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|p| {
                    if let ContentPart::Text { text } = p {
                        Some(text.clone())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(""),
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod data_url_tests {
    use super::*;

    #[test]
    fn decode_data_url_jpeg_base64() {
        let url = "data:image/jpeg;base64,/9j/4AAQ";
        let (bytes, mime) = decode_data_url(url).unwrap();
        assert_eq!(mime, "image/jpeg");
        assert!(!bytes.is_empty());
    }

    #[test]
    fn decode_data_url_rejects_http() {
        let url = "https://example.com/image.jpg";
        let err = decode_data_url(url).unwrap_err();
        assert!(err.to_string().to_lowercase().contains("http"));
    }

    #[test]
    fn decode_data_url_rejects_non_data() {
        let url = "file:///etc/passwd";
        let err = decode_data_url(url).unwrap_err();
        assert!(err.to_string().to_lowercase().contains("data url"));
    }

    /// The process runs with `panic = "abort"`, so a byte-index slice of the
    /// caller's URL in the error path would take the whole node down.
    #[test]
    fn decode_data_url_rejects_multibyte_input_without_panicking() {
        let url = format!("{}é-suffix", "x".repeat(59));
        let err = decode_data_url(&url).unwrap_err();
        assert!(!err.to_string().contains('é'));
    }

    #[test]
    fn decode_data_url_rejects_non_base64() {
        let url = "data:image/jpeg,raw_bytes_here";
        let err = decode_data_url(url).unwrap_err();
        assert!(err.to_string().to_lowercase().contains("base64"));
    }
}

#[cfg(test)]
mod reasoning_tests {
    use super::*;

    #[test]
    fn tool_exchange_survives_mesh_message_conversion_as_prompt_mode_text() {
        use crate::api::openai::types::{FunctionCall, Message, ToolCall};
        let messages = vec![
            Message {
                role: "assistant".to_string(),
                content: Some(MessageContent::Text("checking".to_string())),
                tool_calls: Some(vec![ToolCall {
                    id: "call_1".to_string(),
                    tool_type: "function".to_string(),
                    function: FunctionCall {
                        name: "core.task_list".to_string(),
                        arguments: "{\"limit\":5}".to_string(),
                    },
                }]),
                ..Default::default()
            },
            Message {
                role: "tool".to_string(),
                content: Some(MessageContent::Text("[]".to_string())),
                tool_call_id: Some("call_1".to_string()),
                ..Default::default()
            },
        ];

        let wire = openai_messages_to_protocol(&messages);

        assert_eq!(wire[0].role, "assistant");
        let block = wire[0]
            .content
            .strip_prefix("checking\n<tool_call>")
            .and_then(|rest| rest.strip_suffix("</tool_call>"))
            .expect("call rendered after the text");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(block).unwrap(),
            serde_json::json!({"name": "core.task_list", "arguments": {"limit": 5}})
        );
        assert_eq!(wire[1].role, "user");
        assert_eq!(wire[1].content, "<tool_response>\n[]\n</tool_response>");
    }

    #[test]
    fn openai_reasoning_content_survives_mesh_message_conversion() {
        let messages = vec![crate::api::openai::types::Message {
            role: "assistant".to_string(),
            content: Some(MessageContent::Text("answer".to_string())),
            reasoning_content: Some("reasoning".to_string()),
            ..Default::default()
        }];

        let protocol_messages = openai_messages_to_protocol(&messages);

        assert_eq!(protocol_messages.len(), 1);
        assert_eq!(protocol_messages[0].content, "answer");
        assert_eq!(
            protocol_messages[0].reasoning_content.as_deref(),
            Some("reasoning")
        );
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    use crate::flow_engine::blob_store::InMemoryBlobStore;

    pub(super) fn chat_request() -> ChatCompletionRequest {
        ChatCompletionRequest {
            model: "m".into(),
            messages: vec![Message {
                audio: None,
                role: "user".into(),
                content: Some(MessageContent::Text("hi".into())),
                reasoning_content: None,
                name: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            temperature: None,
            reasoning_effort: None,
            modalities: None,
            audio: None,
            max_tokens: None,
            top_p: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop: None,
            stream: false,
            stream_options: None,
            user: None,
            response_format: None,
            tools: None,
            tool_choice: None,
            n: None,
            memory_options: None,
            audio_input: None,
            extra: Default::default(),
        }
    }

    /// §2.5 - the `/v1` entry point. `actor_user_id` carries the user an API key
    /// resolves to, which the unified server resolved while verifying the key.
    #[tokio::test]
    async fn v1_entry_stamps_api_origin_and_user_bound_key() {
        let blobs: std::sync::Arc<dyn crate::flow_engine::blob_store::BlobStore> =
            std::sync::Arc::new(InMemoryBlobStore::new());
        let (_env, meta) = build_initial_envelope_for_user(
            &chat_request(),
            Some(crate::auth::acl::UserContext::new("user-7", "user")),
            FlowOrigin::Api,
            FlowActor::api_key("key-42", Some("user-7".to_string())),
            &blobs,
        )
        .await
        .expect("seed envelope");
        assert_eq!(meta.origin, FlowOrigin::Api);
        assert_eq!(meta.actor_kind, crate::auth::actor::ActorKind::ApiKey);
        assert_eq!(meta.actor_id.as_deref(), Some("key-42"));
        assert_eq!(meta.actor_user_id.as_deref(), Some("user-7"));
    }

    /// Mesh forwards a call recorded on its originating node and a bus run
    /// records itself; every other origin that reaches the router is recorded.
    #[test]
    fn every_ai_origin_is_recorded_except_mesh_and_bus() {
        assert!(!records_runs(FlowOrigin::Mesh));
        assert!(!records_runs(FlowOrigin::Bus));
        for origin in [
            FlowOrigin::Chat,
            FlowOrigin::Api,
            FlowOrigin::Addon,
            FlowOrigin::Dashboard,
            FlowOrigin::System,
        ] {
            assert!(records_runs(origin), "{origin:?}");
        }
    }

    /// The shared builder is also reached by a nested flow (a chat turn whose
    /// model alias resolves to a flow runs the inner flow through the runtime
    /// executor). It must therefore attach no sink: only the true entry points
    /// record a run, so one turn is exactly one top-level run.
    #[tokio::test]
    async fn the_shared_builder_attaches_no_sink_and_carries_the_callers_org() {
        let blobs: std::sync::Arc<dyn crate::flow_engine::blob_store::BlobStore> =
            std::sync::Arc::new(InMemoryBlobStore::new());
        let (_env, meta) = build_initial_envelope_for_user(
            &chat_request(),
            Some(crate::auth::acl::UserContext::new("user-7", "user").with_org("org-7")),
            FlowOrigin::Chat,
            FlowActor::user("user-7"),
            &blobs,
        )
        .await
        .expect("seed envelope");
        assert!(meta.progress_sink.is_none());
        assert_eq!(meta.org_id.as_deref(), Some("org-7"));
    }

    /// A service key ("group" / "general") has no user behind it - `NULL`, not
    /// an empty string, so the UI can say so explicitly.
    #[tokio::test]
    async fn v1_entry_marks_service_key_without_bound_user() {
        let blobs: std::sync::Arc<dyn crate::flow_engine::blob_store::BlobStore> =
            std::sync::Arc::new(InMemoryBlobStore::new());
        let (_env, meta) = build_initial_envelope_for_user(
            &chat_request(),
            None,
            FlowOrigin::Api,
            FlowActor::api_key("key-svc", None),
            &blobs,
        )
        .await
        .expect("seed envelope");
        assert_eq!(meta.origin, FlowOrigin::Api);
        assert_eq!(meta.actor_id.as_deref(), Some("key-svc"));
        assert_eq!(meta.actor_user_id, None);
    }
}

/// The `/v1` session key is a tenancy boundary beside the owner check of every
/// store. These tests pin the four properties that make a foreign conversation
/// unaddressable.
#[cfg(test)]
mod v1_session_key_tests {
    use super::*;
    use crate::flow_engine::blob_store::InMemoryBlobStore;

    fn request_with_session(session: &str) -> ChatCompletionRequest {
        let mut request = super::provenance_tests::chat_request();
        request.memory_options = Some(crate::api::openai::types::MemoryOptions {
            session_id: Some(session.to_string()),
            ..Default::default()
        });
        request
    }

    async fn session_key(
        user: Option<&str>,
        actor: FlowActor,
        origin: FlowOrigin,
        caller_session: &str,
    ) -> Option<String> {
        let blobs: std::sync::Arc<dyn crate::flow_engine::blob_store::BlobStore> =
            std::sync::Arc::new(InMemoryBlobStore::new());
        let (_env, meta) = build_initial_envelope_for_user(
            &request_with_session(caller_session),
            user.map(|u| crate::auth::acl::UserContext::new(u, "user")),
            origin,
            actor,
            &blobs,
        )
        .await
        .expect("seed envelope");
        meta.session_id
    }

    /// The attack itself: caller B replays caller A's `session_id` verbatim and
    /// must land somewhere else.
    #[tokio::test]
    async fn same_caller_session_isolates_two_identities() {
        let victim = session_key(
            Some("user-victim"),
            FlowActor::api_key("key-victim", Some("user-victim".to_string())),
            FlowOrigin::Api,
            "shared-name",
        )
        .await
        .expect("victim key");
        let attacker = session_key(
            Some("user-attacker"),
            FlowActor::api_key("key-attacker", Some("user-attacker".to_string())),
            FlowOrigin::Api,
            "shared-name",
        )
        .await
        .expect("attacker key");

        assert_ne!(victim, attacker);
        assert_ne!(victim, "shared-name");
        assert_ne!(attacker, "shared-name");
    }

    /// Two distinct service keys are two distinct principals: each keeps memory,
    /// neither reaches the other's.
    #[tokio::test]
    async fn two_service_keys_do_not_share_a_session() {
        let first = session_key(
            None,
            FlowActor::api_key("key-a", None),
            FlowOrigin::Api,
            "shared-name",
        )
        .await
        .expect("first service key");
        let second = session_key(
            None,
            FlowActor::api_key("key-b", None),
            FlowOrigin::Api,
            "shared-name",
        )
        .await
        .expect("second service key");

        assert_ne!(first, second);
    }

    /// Isolation is worthless if it also breaks memory: the legitimate owner must
    /// reach the same bucket on every request, and still keep separate
    /// conversations apart.
    #[tokio::test]
    async fn same_identity_keeps_a_stable_key_per_conversation() {
        let actor = || FlowActor::api_key("key-1", Some("user-1".to_string()));
        let first = session_key(Some("user-1"), actor(), FlowOrigin::Api, "chat-a")
            .await
            .expect("first request");
        let second = session_key(Some("user-1"), actor(), FlowOrigin::Api, "chat-a")
            .await
            .expect("second request");
        let other_conversation = session_key(Some("user-1"), actor(), FlowOrigin::Api, "chat-b")
            .await
            .expect("other conversation");

        assert_eq!(first, second);
        assert_ne!(first, other_conversation);
    }

    /// No identity means no memory. Sharing one unowned namespace would rebuild
    /// the very defect this key exists to close.
    #[tokio::test]
    async fn request_without_identity_gets_no_session_memory() {
        let key = session_key(None, FlowActor::system(), FlowOrigin::Api, "chat-a").await;
        assert_eq!(key, None);
    }

    /// Injectivity: a naive `identity:caller` join would hand ("u", "a:b") and
    /// ("u:a", "b") the same conversation.
    #[tokio::test]
    async fn separator_shifts_between_identity_and_session_do_not_collide() {
        let left = session_key(
            Some("u"),
            FlowActor::api_key("key-1", Some("u".to_string())),
            FlowOrigin::Api,
            "a:b",
        )
        .await
        .expect("left key");
        let right = session_key(
            Some("u:a"),
            FlowActor::api_key("key-1", Some("u:a".to_string())),
            FlowOrigin::Api,
            "b",
        )
        .await
        .expect("right key");

        assert_ne!(left, right);
    }

    /// Only `/v1` is re-keyed. On surfaces where the server already picked the id
    /// (dashboard chat, project chat) rewriting it would orphan every existing
    /// conversation.
    #[tokio::test]
    async fn non_api_origins_keep_their_server_chosen_session_id() {
        for origin in [FlowOrigin::Chat, FlowOrigin::Project, FlowOrigin::Addon] {
            let key = session_key(
                Some("user-1"),
                FlowActor::user("user-1"),
                origin,
                "conversation-42",
            )
            .await;
            assert_eq!(key.as_deref(), Some("conversation-42"));
        }
    }
}

#[cfg(test)]
mod recording_org_tests {
    use super::*;

    fn user_with_orgs(orgs: &[&str]) -> (std::sync::Arc<crate::dispatch::AppState>, String) {
        let state = crate::dispatch::AppState::for_test();
        let user = crate::db::repository::create_user_account(
            &state.db,
            "two-orgs",
            "hash",
            "Two orgs",
            "two-orgs@example.test",
        )
        .expect("user");
        for (index, org) in orgs.iter().enumerate() {
            let org_id = if *org == "default" {
                crate::services::org::DEFAULT_ORG_ID.to_string()
            } else {
                crate::services::org::repo::create_organization(
                    &state.db,
                    org,
                    &format!("{org}-{index}"),
                    None,
                    None,
                    None,
                    None,
                )
                .expect("org")
                .org_id
            };
            crate::services::org::add_membership(&state.db, &org_id, &user, "role-org-viewer", "test")
                .expect("membership");
        }
        (state, user)
    }

    fn recorded_org(
        db: &crate::db::DbPool,
        user: &str,
        hint: Option<&str>,
    ) -> Option<String> {
        let mut meta = FlowRequestMeta::new("run", FlowOrigin::Dashboard, FlowActor::user(user));
        meta.user_id = Some(user.to_string());
        start_recording(&mut meta, Some(db), hint);
        meta.org_id
    }

    /// A user in one organisation is filed under it.
    #[test]
    fn a_single_membership_names_the_organisation() {
        let (state, user) = user_with_orgs(&["default"]);
        assert_eq!(
            recorded_org(&state.db, &user, None).as_deref(),
            Some(crate::services::org::DEFAULT_ORG_ID)
        );
    }

    /// With several memberships and no organisation named, the oldest one is
    /// not a guess worth storing: the run is filed without one.
    #[test]
    fn several_memberships_without_a_named_organisation_store_none() {
        let (state, user) = user_with_orgs(&["default", "second"]);
        assert_eq!(recorded_org(&state.db, &user, None), None);
    }

    /// The organisation the session acts in wins over the user's other ones.
    #[test]
    fn the_named_organisation_wins_for_a_user_in_two() {
        let (state, user) = user_with_orgs(&["default", "second"]);
        assert_eq!(
            recorded_org(&state.db, &user, Some("org-b")).as_deref(),
            Some("org-b")
        );
    }

    /// A call nested in a run already on the log, or a bus/mesh call, opens none.
    #[test]
    fn a_nested_call_is_not_recorded_again() {
        let nested = crate::compliance::ai_gateway::AiGatewayContext {
            parent_run: Some(crate::flow_engine::dispatchers::ParentRun::unrecorded(FlowOrigin::Chat)),
            ..Default::default()
        };
        assert!(!records_call(FlowOrigin::Chat, Some(&nested)));
        assert!(records_call(FlowOrigin::Chat, None));
        assert!(!records_call(FlowOrigin::Bus, None));
    }
}

#[cfg(test)]
mod caller_scope_tests {
    use super::*;
    use crate::compliance::ai_gateway::AiGatewayContext;
    use serde_json::json;

    fn run() -> (FlowEnvelope, FlowRequestMeta) {
        (
            FlowEnvelope::empty(),
            FlowRequestMeta::new("req-1", FlowOrigin::Addon, FlowActor::system()),
        )
    }

    fn addon_context() -> AiGatewayContext {
        AiGatewayContext {
            addon_id: Some("rag".into()),
            org_id: Some("org-addon".into()),
            flow_meta: [
                ("collection_id".to_string(), json!("col-1")),
                ("top_k".to_string(), json!(5)),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }
    }

    /// An addon's run searches its own space and only the collection it
    /// named: identity and scope reach the run exactly as the context holds them.
    #[test]
    fn the_addon_identity_and_its_collection_reach_the_run() {
        let (mut initial, mut meta) = run();
        apply_caller_scope(&mut initial, &mut meta, Some(&addon_context()));
        assert_eq!(meta.addon_id.as_deref(), Some("rag"));
        assert_eq!(meta.org_id.as_deref(), Some("org-addon"));
        assert_eq!(initial.meta.get("collection_id"), Some(&json!("col-1")));
        assert_eq!(initial.meta.get("top_k"), Some(&json!(5)));
    }

    /// The context fills gaps only: an identity Core already put on the run
    /// and a key the request seeded stay as they were.
    #[test]
    fn the_context_never_replaces_what_the_run_already_carries() {
        let (mut initial, mut meta) = run();
        meta.addon_id = Some("caller".into());
        meta.org_id = Some("org-user".into());
        initial.meta.insert("model".into(), json!("m"));
        initial.meta.insert("collection_id".into(), json!("seeded"));
        let mut context = addon_context();
        context
            .flow_meta
            .insert("model".into(), json!("other-model"));
        apply_caller_scope(&mut initial, &mut meta, Some(&context));
        assert_eq!(meta.addon_id.as_deref(), Some("caller"));
        assert_eq!(meta.org_id.as_deref(), Some("org-user"));
        assert_eq!(initial.meta.get("model"), Some(&json!("m")));
        assert_eq!(initial.meta.get("collection_id"), Some(&json!("seeded")));
    }

    /// A caller without a gateway context (`/v1`, camera, agent) keeps a run
    /// with no addon identity and no collection filter.
    #[test]
    fn no_context_leaves_the_run_untouched() {
        let (mut initial, mut meta) = run();
        apply_caller_scope(&mut initial, &mut meta, None);
        assert!(meta.addon_id.is_none());
        assert!(meta.org_id.is_none());
        assert!(initial.meta.is_empty());
    }

    #[derive(Default)]
    struct Recorded {
        events: parking_lot::Mutex<Vec<String>>,
    }

    impl crate::flow_engine::dispatchers::progress::ProgressSink for Recorded {
        fn emit(
            &self,
            scope: &str,
            event: crate::flow_engine::dispatchers::progress::ProgressEvent,
        ) {
            self.events.lock().push(format!("{scope}:{event:?}"));
        }

        fn wants_io(&self) -> bool {
            true
        }
    }

    /// Every settled step is reported, and the run's own sink still gets every
    /// event and keeps deciding whether content is stored.
    #[test]
    fn flow_steps_count_settled_steps_and_keep_the_runs_sink() {
        use crate::flow_engine::dispatchers::progress::ProgressEvent;
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&count);
        let steps = FlowSteps::new(move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let inner = std::sync::Arc::new(Recorded::default());
        let sink = steps.observe(inner.clone());
        assert!(sink.wants_io());
        sink.emit(
            "run-1",
            ProgressEvent::NodeStarted {
                invocation: crate::flow_engine::dispatchers::progress::StepInvocation::new(),
                node_id: "retrieve".into(),
                node_type: "vector".into(),
            },
        );
        sink.emit(
            "run-1",
            ProgressEvent::NodeFinished {
                call_id: uuid::Uuid::now_v7().to_string(),
                node_id: "retrieve".into(),
                status: "ok".into(),
            },
        );
        sink.emit(
            "run-1",
            ProgressEvent::NodeFinished {
                call_id: uuid::Uuid::now_v7().to_string(),
                node_id: "rerank".into(),
                status: "ok".into(),
            },
        );
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(inner.events.lock().len(), 3);
    }

    #[test]
    fn flow_citations_keep_a_list_and_hand_it_over_once() {
        let sink = FlowCitations::new();
        let reader = sink.clone();
        let mut meta = std::collections::BTreeMap::new();
        meta.insert("rag_citations".to_string(), json!([{"doc_id": "d1"}]));
        sink.publish(&meta);
        assert_eq!(reader.take(), Some(json!([{"doc_id": "d1"}])));
        assert_eq!(reader.take(), None, "handed over once");

        // An empty list is still a search flow's answer; a run that named no
        // citations, or something that is not a list, publishes nothing.
        meta.insert("rag_citations".to_string(), json!([]));
        sink.publish(&meta);
        assert_eq!(reader.take(), Some(json!([])));
        meta.insert("rag_citations".to_string(), json!("not a list"));
        sink.publish(&meta);
        assert_eq!(reader.take(), None);
        sink.publish(&std::collections::BTreeMap::new());
        assert_eq!(reader.take(), None);
    }
}
