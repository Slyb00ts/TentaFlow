// ===== File: meeting/flow_turn.rs - one Meeting Bot turn through the flow engine =====
//
// The bot sends a speech segment (`ModelPayload::FlowInvoke`) over its reverse
// QUIC stream; Core builds the envelope (audio payload + meeting context as
// `input_0`), runs the session's flow (stt → combine → llm → tts) and streams
// `Transcript` / `TextDelta` / `AudioChunk` / `Done` back. The bot never picks
// models or flows - everything is resolved from the session row.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use futures::stream::BoxStream;
use futures::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use tentaflow_protocol::{
    ErrorInfo, ErrorType, FlowInvokePayload, MeetingEventPayload, MeetingLiveEvent,
    ModelStreamChunk, StreamChunkType,
};

use crate::db::repository::transcripts::{self as sessions_repo, SessionRow};
use crate::db::seed::MEETING_BOT_FLOW_ID;
use crate::db::DbPool;
use crate::flow_engine::dispatcher::{DispatchError, FlowActor, FlowOrigin, FlowRequestMeta};
use crate::flow_engine::envelope::{ArtifactProvenance, EnvelopeDelta, FlowEnvelope, FlowValue};
use crate::meeting::manager::{DEFAULT_LLM_ALIAS, DEFAULT_STT_ALIAS, DEFAULT_TTS_ALIAS};
use crate::routing::transcript_store::{self, TranscriptBuilder};
use crate::routing::Router;

/// Identity of the sidecar that opened the reverse stream, as registered in
/// `ServiceManager::register_meeting_bot` (`meeting-bot-<session_id>`).
#[derive(Debug, Clone)]
pub struct ReverseCaller {
    pub service_name: String,
}

/// Hard ceiling for one segment. The bot caps speech far below it (15 s of
/// 16 kHz i16 mono is 480 KiB), so anything reaching 4 MiB is a broken or
/// hostile sender, not speech.
pub const MAX_TURN_AUDIO_BYTES: usize = 4 * 1024 * 1024;
/// The LLM's "stay silent" convention (see the factory Meeting Bot prompt).
const NO_RESPONSE_MARKER: &str = "<NO_RESPONSE>";
/// Text held back before deciding whether the answer starts with the marker;
/// the marker is 13 bytes, tokenizers may split it, 32 covers every split.
const EARLY_GUARD_MAX: usize = 32;
/// Ceiling on TTS bytes held back while the guard window is undecided. At
/// 16 kHz 16-bit mono this is ~16 s of speech - far more audio than the first
/// EARLY_GUARD_MAX characters of text can justify, so crossing it means the
/// flow is misbehaving and the turn is aborted instead of buffering forever.
const HELD_AUDIO_MAX_BYTES: usize = 512 * 1024;
/// How many previous utterances of the meeting go into the LLM context.
const CONTEXT_TRANSCRIPT_ENTRIES: usize = 8;
/// Budget of a whole turn (STT + LLM + TTS); the bot times out at 30 s for
/// the transcript alone, so this only bounds a wedged backend.
const TURN_DEADLINE: Duration = Duration::from_secs(120);
/// The bot's microphone plays 16 kHz mono 16-bit PCM and nothing else.
const BOT_PCM_RATE: u32 = 16_000;
pub(crate) const NEMOTRON_MODEL: &str = "nemotron-3.5-asr-streaming-0.6b";
/// Label of speech nobody could attribute.
const UNKNOWN_SPEAKER: &str = "Nieznany";
/// Segments in which a voice cluster was heard under one Teams name before
/// that name is lent to the cluster's unattributed speech.
const VOICE_NAME_MIN_VOTES: u32 = 2;

/// Result of draining the flow stream into protocol chunks.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PumpOutcome {
    /// Nothing was forwarded and the execution was cancelled.
    Silenced(SilenceReason),
    /// Text/audio were forwarded; counts are for logs and tests.
    Completed {
        text_chunks: usize,
        audio_chunks: usize,
    },
    Failed(String),
}

/// Why a turn produced no answer. The two cases look identical on the wire but
/// mean different things operationally: the marker is the prompt working as
/// designed, an empty answer is a model or backend that said nothing.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum SilenceReason {
    /// The model emitted the `<NO_RESPONSE>` marker.
    Marker,
    /// The model produced no text at all.
    NoText,
}

impl SilenceReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SilenceReason::Marker => "no_response_marker",
            SilenceReason::NoText => "empty_answer",
        }
    }
}

/// Meeting context the bot attaches to the turn (everything optional).
#[derive(Debug, Default, Clone)]
pub(crate) struct TurnContext {
    pub active_speaker: Option<String>,
    pub roster_json: Option<String>,
    pub hint: Option<String>,
    pub notes: Option<String>,
}

/// Entry point from `dispatch_reverse_stream_request`.
pub async fn run_flow_turn(
    router: &Router,
    request_id: String,
    payload: FlowInvokePayload,
    caller: Option<&ReverseCaller>,
    tx: &UnboundedSender<Vec<u8>>,
) {
    let emit = |chunk: StreamChunkType| {
        send_chunk(tx, &request_id, chunk);
    };

    let Some(caller) = caller else {
        emit(error_chunk(
            ErrorType::InvalidRequest,
            "FlowInvoke is accepted only from a registered sidecar service",
        ));
        return;
    };
    let Some(db) = router.db.clone() else {
        emit(error_chunk(
            ErrorType::InternalError,
            "FlowInvoke: router without DB",
        ));
        return;
    };
    // Platform contract: an entry point that bypasses dispatch checks the
    // instance itself. Meeting Bot drains on disable - a turn of a RUNNING
    // session must keep working after the toggle (only SessionStart refuses),
    // so this refuses solely the uninstalled case.
    if !crate::dispatch::app_gate::package_instance_installed(&db, "meeting-bot") {
        emit(error_chunk(
            ErrorType::InvalidRequest,
            "FlowInvoke: meeting-bot application is not installed",
        ));
        return;
    }
    let Some(dispatcher) = router.flow_dispatcher().cloned() else {
        emit(error_chunk(
            ErrorType::InternalError,
            "FlowInvoke: flow dispatcher not wired",
        ));
        return;
    };

    let meta_get = |key: &str| -> Option<String> {
        payload
            .meta
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.trim().is_empty())
    };
    let Some(meeting_id) = meta_get("meeting_id").or_else(|| payload.session_id.clone()) else {
        emit(error_chunk(
            ErrorType::InvalidRequest,
            "FlowInvoke: meeting_id is required",
        ));
        return;
    };
    let final_transcript = payload.audio.is_some() && meta_get("respond").as_deref() == Some("false");
    let session = match lookup_owned_session(&db, &meeting_id, caller, final_transcript) {
        Ok(s) => s,
        Err(msg) => {
            emit(error_chunk(
                ErrorType::InvalidRequest,
                &format!("FlowInvoke: {msg}"),
            ));
            return;
        }
    };
    // Explicit parse: a typo ("yes", "1") must not silently mean "answer in
    // the meeting" - the bot always sends the canonical spelling.
    let respond = match meta_get("respond").as_deref() {
        None | Some("true") => true,
        Some("false") => false,
        Some(other) => {
            emit(error_chunk(
                ErrorType::InvalidRequest,
                &format!("FlowInvoke: meta 'respond' must be 'true' or 'false', got '{other}'"),
            ));
            return;
        }
    };

    if payload.audio.is_none() && payload.text.as_deref().unwrap_or("").trim().is_empty() {
        emit(error_chunk(
            ErrorType::InvalidRequest,
            "FlowInvoke: neither audio nor text given",
        ));
        return;
    }
    if let Some(audio) = payload.audio.as_ref() {
        if audio.audio_data.len() > MAX_TURN_AUDIO_BYTES {
            emit(error_chunk(
                ErrorType::InvalidRequest,
                &format!(
                    "FlowInvoke: audio {} bytes exceeds limit {}",
                    audio.audio_data.len(),
                    MAX_TURN_AUDIO_BYTES
                ),
            ));
            return;
        }
    }

    let pipeline = SessionPipeline::from_row(&session);
    let flow_id = payload
        .flow_id
        .clone()
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| pipeline.flow_id.clone());
    let language = payload
        .audio
        .as_ref()
        .and_then(|a| a.language.clone())
        .or_else(|| meta_get("language"));
    let turn_started = Instant::now();
    let context = TurnContext {
        notes: match sessions_repo::list_summaries_for_meeting(&db, session.id, 1) {
            Ok(rows) => rows.into_iter().next().map(|row| row.summary_text),
            Err(error) => {
                warn!(target: "meeting::flow_turn", %error, "Cannot read meeting notes");
                None
            }
        },
        active_speaker: meta_get("active_speaker"),
        roster_json: meta_get("roster"),
        hint: payload.text.clone().filter(|t| !t.trim().is_empty()),
    };

    // Diarization runs on the raw segment concurrently with the flow (it is
    // CPU-bound and independent of the transcript); joined after the
    // transcript is known, exactly like the plain STT reverse path.
    let diarization = spawn_diarization(
        router.db.clone(),
        payload.audio.as_ref().map(|a| a.audio_data.as_slice()),
        &meeting_id,
    );

    let mut envelope = match build_turn_envelope(
        dispatcher.blobs(),
        payload
            .audio
            .as_ref()
            .map(|a| (a.audio_data.clone(), a.mime.clone(), a.sample_rate)),
        &context,
        &meeting_id,
    )
    .await
    {
        Ok(e) => e,
        Err(e) => {
            emit(error_chunk(
                ErrorType::InternalError,
                &format!("FlowInvoke: {e}"),
            ));
            return;
        }
    };
    apply_pipeline_meta(
        &mut envelope,
        &pipeline,
        &meeting_id,
        language.as_deref(),
        respond,
    );

    // Only the registered meeting sidecar supplies live decoder output. Empty
    // output is meaningful and must not be replaced by the reference recognizer.
    let live = payload.meta.iter().find(|(k, _)| k == "nemotron_transcript");
    if let Some((_, text)) = live {
        if payload.audio.is_none() || text.len() > 8192 {
            emit(error_chunk(ErrorType::InvalidRequest, "Invalid streaming STT result"));
            return;
        }
        envelope.meta.insert("nemotron_transcript".into(), text.clone().into());
    }

    // §2.5 - a person invited the bot to this meeting, and the session row
    // records who. The bot cannot claim it: `lookup_owned_session` already tied
    // this turn to the row whose container name matches the registered service,
    // so the owner is resolved server-side and never taken from the payload. A
    // row predating the owner column has nobody to name, and naming the meeting
    // is the honest answer there rather than inventing a user.
    let actor = match session.owner_user_id.as_deref() {
        Some(owner) => FlowActor::user(owner),
        None => FlowActor::system_component(meeting_id.clone()),
    };
    // The run is keyed by an id the server mints. The sidecar's `request_id`
    // names the reverse stream the chunks go back on and nothing else: it is a
    // peer's value, and two meetings could send the same one.
    let mut req_meta = FlowRequestMeta::new(
        format!("meeting-{}", uuid::Uuid::new_v4()),
        FlowOrigin::Meeting,
        actor,
    );
    req_meta.user_id = session.owner_user_id.clone();
    req_meta.session_id = Some(meeting_id.clone());
    req_meta.deadline = Some(Instant::now() + TURN_DEADLINE);
    crate::routing::start_recording(&mut req_meta, Some(&db), None);
    // Subscribed before dispatch so the first block is not missed; aborted
    // when the turn returns.
    let _steps = forward_flow_steps(&req_meta.progress_scope(), tx.clone(), request_id.clone());
    let cancel = req_meta.cancel_token.clone();
    // Armed for the whole turn: if the reverse stream breaks, the listener
    // aborts this task and the guard's Drop cancels the flow. Without it a
    // torn-down consumer would leave LLM + TTS grinding until TURN_DEADLINE.
    let cancel_guard = cancel.clone().drop_guard();

    let exec = match dispatcher
        .dispatch_by_flow_id_streaming(flow_id.clone(), envelope, req_meta)
        .await
    {
        Ok(exec) => exec,
        Err(e) => {
            emit(dispatch_error_chunk(&e));
            return;
        }
    };
    tokio::spawn(async move {
        match exec.outcome.await {
            Ok(o) => info!(
                target: "meeting::flow_turn",
                latency_ms = o.total_latency_ms,
                error = ?o.error,
                "meeting turn completed"
            ),
            Err(_) => warn!(target: "meeting::flow_turn", "meeting turn finalizer dropped"),
        }
    });

    // Only the current utterance can authorize playback. History, roster and
    // audio hints can also contain the wake word.
    let addressed = if payload.audio.is_some() {
        let transcript = exec
            .producer_input
            .meta
            .get("stt_transcript")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if transcript.is_empty() {
            cancel.cancel();
            drop(exec.stream);
            emit(StreamChunkType::Done {
                final_metrics: None,
            });
            return;
        }
        record_transcript(
            &meeting_id,
            &transcript,
            if live.is_some() { NEMOTRON_MODEL } else { &pipeline.stt_alias },
            TranscriptSource {
                timestamp_ms: meta_get("timestamp_ms").and_then(|v| v.parse().ok()),
                browser_speaker: context.active_speaker.as_deref(),
                language: language.as_deref(),
                started: turn_started,
            },
            diarization,
        )
        .await;
        let addressed = calls_assistant(pipeline.assistant.as_deref(), &transcript);
        emit(StreamChunkType::Transcript(transcript));
        addressed
    } else {
        payload.text.as_deref().is_some_and(|text| calls_assistant(pipeline.assistant.as_deref(), text))
    };

    if !respond || !addressed {
        cancel.cancel();
        drop(exec.stream);
        emit(StreamChunkType::Done {
            final_metrics: None,
        });
        return;
    }

    match pump_stream(exec.stream, cancel, &emit).await {
        PumpOutcome::Silenced(reason) => {
            info!(
                target: "meeting::flow_turn",
                meeting_id = %meeting_id,
                reason = reason.as_str(),
                "bot stays silent"
            );
            emit(StreamChunkType::Done {
                final_metrics: None,
            });
        }
        PumpOutcome::Completed {
            text_chunks,
            audio_chunks,
        } => {
            // The stream ended on its own, so the flow is past its last node;
            // cancelling now would only mark a finished execution as aborted.
            cancel_guard.disarm();
            info!(
                target: "meeting::flow_turn",
                meeting_id = %meeting_id,
                text_chunks,
                audio_chunks,
                "meeting turn streamed"
            );
            emit(StreamChunkType::Done {
                final_metrics: None,
            });
        }
        PumpOutcome::Failed(msg) => {
            warn!(target: "meeting::flow_turn", meeting_id = %meeting_id, "meeting turn failed: {msg}");
            emit(error_chunk(ErrorType::InternalError, &msg));
        }
    }
}

/// Effective models/flow of a session. Rows older than migration 131 carry
/// NULLs and fall back to the same defaults `start_session` would have used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionPipeline {
    pub stt_alias: String,
    pub llm_alias: String,
    pub tts_alias: String,
    pub assistant: Option<String>,
    pub flow_id: String,
}

impl SessionPipeline {
    pub(crate) fn from_row(row: &SessionRow) -> Self {
        let pick = |v: &Option<String>, default: &str| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .to_string()
        };
        Self {
            stt_alias: pick(&row.stt_alias, DEFAULT_STT_ALIAS),
            llm_alias: pick(&row.llm_alias, DEFAULT_LLM_ALIAS),
            tts_alias: pick(&row.tts_alias, DEFAULT_TTS_ALIAS),
            assistant: row.assistant.clone(),
            flow_id: pick(&row.flow_id, MEETING_BOT_FLOW_ID),
        }
    }
}

/// The single ownership gate for every sidecar-initiated request that names a
/// meeting (flow turns, STT audio, meeting events): the session must exist, be
/// live, and its container name recorded at spawn must equal the service name
/// the reverse listener was registered under - so a bot cannot drive another
/// meeting. The SQLite error text never leaves the process: a caller that can
/// probe storage failures learns about our schema, so it only sees "session
/// lookup failed" while the detail goes to the log.
pub(crate) fn lookup_owned_session(
    db: &DbPool,
    meeting_id: &str,
    caller: &ReverseCaller,
    allow_final_notes: bool,
) -> Result<SessionRow, String> {
    let row = sessions_repo::get_session_by_meeting_key(db, meeting_id)
        .map_err(|e| {
            warn!(
                target: "meeting::flow_turn",
                service = %caller.service_name,
                "session lookup failed: {e}"
            );
            "session lookup failed".to_string()
        })?
        .ok_or_else(|| format!("unknown meeting_id '{meeting_id}'"))?;
    if row.container_name.as_deref() != Some(caller.service_name.as_str()) {
        return Err(format!(
            "meeting '{meeting_id}' does not belong to service '{}'",
            caller.service_name
        ));
    }
    if row.ended_at.is_some()
        || row.status == "ended"
        || (row.status == "leaving" && !allow_final_notes)
    {
        return Err(format!("meeting '{meeting_id}' is no longer active"));
    }
    Ok(row)
}

/// Audio payload (raw PCM is wrapped into WAV so every STT backend can decode
/// it) plus the meeting context as `input_0` - the trigger's text port, read
/// by `combine` together with the STT output.
pub(crate) async fn build_turn_envelope(
    blobs: Arc<dyn crate::flow_engine::blob_store::BlobStore>,
    audio: Option<(Vec<u8>, String, Option<u32>)>,
    context: &TurnContext,
    meeting_id: &str,
) -> anyhow::Result<FlowEnvelope> {
    let mut env = FlowEnvelope::empty();
    let context_text = build_context_text(context, meeting_id);

    match audio {
        Some((bytes, mime, sample_rate)) => {
            let (bytes, mime, sample_rate) = if is_raw_pcm(&mime) {
                let rate = sample_rate.unwrap_or(16_000);
                (
                    wrap_pcm16_in_wav(&bytes, rate),
                    "audio/wav".to_string(),
                    Some(rate),
                )
            } else {
                (bytes, mime, sample_rate)
            };
            let blob_ref = blobs.put(bytes, &mime).await?;
            env.payload = FlowValue::Audio {
                blob_ref,
                mime,
                sample_rate,
            };
            env.put_artifact(
                "input_0",
                FlowValue::Text(context_text),
                ArtifactProvenance {
                    producer_node_id: "meeting-bot".into(),
                    producer_node_type: "flow_invoke".into(),
                    timestamp_ms: now_ms(),
                },
            )?;
        }
        None => {
            env.payload = FlowValue::Text(context_text);
        }
    }
    Ok(env)
}

/// Meta contract of the factory flow: models come from the session, audio out
/// only when the bot wants an answer, `format=wav` because only the WAV header
/// carries the engine's sample rate: raw PCM from Supertonic is 44.1 kHz with
/// nothing saying so, and played as 16 kHz it was a 2.8x slowed crackle.
/// `to_bot_pcm` turns each WAV into the 16 kHz frames the bot plays.
pub(crate) fn apply_pipeline_meta(
    env: &mut FlowEnvelope,
    pipeline: &SessionPipeline,
    meeting_id: &str,
    language: Option<&str>,
    respond: bool,
) {
    use serde_json::Value;
    env.set_output_audio(respond);
    let identity = match pipeline.assistant.as_deref() {
        Some("doris") => "Reagujesz tylko na imię Doris.",
        Some("jarvis") => "Reagujesz na Jarvis lub dżarwis.",
        _ => "Masz na imię Jarvis. Reagujesz na Jarvis lub dżarwis.",
    };
    env.context.system_prompts.push(identity.to_owned());
    if let Some(assistant) = pipeline.assistant.as_deref() {
        env.set_assistant(assistant);
    }
    env.meta
        .insert("model".into(), Value::String(pipeline.llm_alias.clone()));
    env.meta.insert(
        "stt_model".into(),
        Value::String(pipeline.stt_alias.clone()),
    );
    env.meta.insert(
        "tts_model".into(),
        Value::String(pipeline.tts_alias.clone()),
    );
    env.meta
        .insert("meeting_id".into(), Value::String(meeting_id.to_string()));
    env.meta
        .insert("format".into(), Value::String("wav".into()));
    if let Some(lang) = language.filter(|l| !l.trim().is_empty()) {
        env.meta
            .insert("language".into(), Value::String(lang.to_string()));
    }
}

/// Human-readable meeting state for the LLM: who is speaking, who is present,
/// the last utterances. Kept as plain labelled lines - the flow's own system
/// prompt decides how to use them.
pub(crate) fn build_context_text(context: &TurnContext, meeting_id: &str) -> String {
    let mut lines: Vec<String> = vec!["Meeting context:".to_string()];
    if let Some(speaker) = context.active_speaker.as_deref().map(str::trim) {
        if !speaker.is_empty() {
            lines.push(format!("Active speaker: {speaker}"));
        }
    }
    let participants = roster_names(context.roster_json.as_deref());
    if !participants.is_empty() {
        lines.push(format!("Participants: {}", participants.join(", ")));
    }
    if let Some(notes) = context.notes.as_deref().filter(|text| !text.is_empty()) {
        // Keep both the opening and the latest agreements within the turn budget.
        let excerpt = if notes.chars().count() > 6000 {
            let start: String = notes.chars().take(3000).collect();
            let offset = notes.char_indices().rev().nth(2999).unwrap().0;
            let end = &notes[offset..];
            format!("{start}\n[…]\n{end}")
        } else {
            notes.to_owned()
        };
        lines.push(format!("Meeting notes so far (background only):\n{excerpt}"));
    }
    let recent = transcript_store::recent_for_meeting(meeting_id, CONTEXT_TRANSCRIPT_ENTRIES);
    if !recent.is_empty() {
        lines.push("Recent transcript:".to_string());
        for entry in recent {
            lines.push(format!("[{}]: {}", entry.speaker, entry.text));
        }
    }
    lines.push("Current utterance:".to_string());
    if let Some(hint) = context.hint.as_deref().map(str::trim) {
        if !hint.is_empty() {
            lines.push(hint.to_string());
        }
    }
    lines.join("\n")
}

fn calls_assistant(assistant: Option<&str>, utterance: &str) -> bool {
    utterance
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| match assistant {
            Some("doris") => word.eq_ignore_ascii_case("doris"),
            Some("jarvis") | None => matches!(word.to_lowercase().as_str(), "jarvis" | "dżarwis"),
            _ => false,
        })
}

/// Names from the bot's roster snapshot: a JSON array of names, or of
/// `RosterEntry`-like objects. Anything unparsable yields no participants
/// rather than an error - the roster is context, not input.
fn roster_names(roster_json: Option<&str>) -> Vec<String> {
    let Some(raw) = roster_json else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(entries)) = serde_json::from_str::<serde_json::Value>(raw)
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|e| {
            e.as_str()
                .or_else(|| e.get("speaker_name").and_then(|v| v.as_str()))
                .or_else(|| e.get("speaker_id").and_then(|v| v.as_str()))
                .or_else(|| e.get("name").and_then(|v| v.as_str()))
        })
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect::<String>()
        })
        .filter(|s| !s.trim().is_empty())
        .take(64)
        .collect()
}

fn is_raw_pcm(mime: &str) -> bool {
    matches!(
        mime.to_ascii_lowercase().as_str(),
        "audio/pcm" | "audio/l16" | "audio/x-raw" | "pcm"
    )
}

/// 44-byte RIFF header for 16-bit mono little-endian PCM.
pub(crate) fn wrap_pcm16_in_wav(pcm: &[u8], sample_rate: u32) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let byte_rate = sample_rate * 2;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// -----------------------------------------------------------------------------
// Transcript persistence shared with the plain STT reverse path
// -----------------------------------------------------------------------------

/// Speaker identification job started before the transcript exists.
pub(crate) struct DiarizationTask {
    #[cfg(feature = "inference-diarization")]
    handle: Option<tokio::task::JoinHandle<Option<crate::diarization::service::IdentifyResult>>>,
}

/// Starts WeSpeaker identification of the segment (CPU-bound, so
/// `spawn_blocking`) when diarization is compiled in and a DB is available.
pub(crate) fn spawn_diarization(
    db: Option<DbPool>,
    audio: Option<&[u8]>,
    meeting_id: &str,
) -> DiarizationTask {
    #[cfg(feature = "inference-diarization")]
    {
        let handle = match (db, audio) {
            (Some(pool), Some(bytes)) => {
                let audio_clone = bytes.to_vec();
                let mid = meeting_id.to_string();
                Some(tokio::task::spawn_blocking(move || {
                    crate::diarization::identify_speaker_with_profiles(&pool, &audio_clone, &mid)
                }))
            }
            _ => None,
        };
        DiarizationTask { handle }
    }
    #[cfg(not(feature = "inference-diarization"))]
    {
        let _ = (db, audio, meeting_id);
        DiarizationTask {}
    }
}

/// What a voice embedding said about a segment.
struct VoiceMatch {
    label: String,
    profile_id: Option<i64>,
    confidence: Option<f32>,
    is_enrolled: bool,
}

async fn await_diarization(task: DiarizationTask) -> Option<VoiceMatch> {
    #[cfg(feature = "inference-diarization")]
    {
        let ident = task.handle?.await.ok().flatten()?;
        Some(VoiceMatch {
            label: ident.label,
            profile_id: ident.profile_id,
            confidence: ident.confidence,
            is_enrolled: ident.is_enrolled,
        })
    }
    #[cfg(not(feature = "inference-diarization"))]
    {
        let _ = task;
        None
    }
}

/// Where a transcript came from, beyond its text.
pub(crate) struct TranscriptSource<'a> {
    pub timestamp_ms: Option<u64>,
    /// The name the bot's browser heard speaking (Teams display name).
    pub browser_speaker: Option<&'a str>,
    pub language: Option<&'a str>,
    pub started: Instant,
}

/// Records the utterance (live store + DB) and shows it in the dashboard.
/// The speaker is the Teams name the browser heard; without one, the name a
/// voice cluster was heard under earlier in the meeting; without that, the
/// voice cluster or enrolled profile itself. Empty text is never recorded.
pub(crate) async fn record_transcript(
    meeting_id: &str,
    text: &str,
    model: &str,
    source: TranscriptSource<'_>,
    diarization: DiarizationTask,
) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    let voice = await_diarization(diarization).await;
    let browser_speaker = source
        .browser_speaker
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let (Some(name), Some(v)) = (browser_speaker, voice.as_ref()) {
        voice_names::observe(meeting_id, &v.label, name);
    }

    let mut builder = TranscriptBuilder::new(text, model).meeting_id(meeting_id);
    let mut is_enrolled = false;
    let mut confidence = None;
    match (browser_speaker, voice) {
        (Some(name), _) => builder = builder.speaker(name),
        (None, Some(v)) => match voice_names::name_for(meeting_id, &v.label) {
            Some(name) => {
                builder = builder.speaker(name);
                confidence = v.confidence;
            }
            None => {
                builder = builder.speaker(v.label);
                if let Some(pid) = v.profile_id {
                    builder = builder.profile_id(pid);
                }
                if let Some(c) = v.confidence {
                    builder = builder.confidence(c);
                }
                is_enrolled = v.is_enrolled;
                confidence = v.confidence;
            }
        },
        (None, None) => builder = builder.speaker(UNKNOWN_SPEAKER),
    }
    let speaker = builder.speaker.clone();
    let profile_id = builder.profile_id;
    let mut entry = builder.build();
    if let Some(timestamp) = source.timestamp_ms {
        entry.timestamp_ms = timestamp;
    }
    let timestamp_ms = entry.timestamp_ms as i64;
    transcript_store::push_entry(entry);
    crate::dispatch::meeting_live_broadcast::publish(MeetingLiveEvent {
        meeting_key: meeting_id.to_string(),
        timestamp_ms,
        payload: MeetingEventPayload::TranscriptEntry {
            speaker_id: speaker.clone(),
            speaker_name: Some(speaker.clone()),
            is_enrolled,
            speaker_confidence: confidence,
            text: text.to_string(),
            language: source.language.map(str::to_string),
            resolved_stt_model: model.to_string(),
            latency_ms: source.started.elapsed().as_millis() as u64,
        },
    });
    // Metrics only: the utterance and the speaker's name are personal data of
    // meeting participants and must never reach the log. The diarization
    // profile id (a database key) is the only speaker reference kept here.
    info!(
        target: "meeting::flow_turn",
        model = %model,
        chars = text.chars().count(),
        browser_named = browser_speaker.is_some(),
        profile_id = ?profile_id,
        "transcript recorded"
    );
    Some(speaker)
}

/// Per-meeting memory of which Teams name each voice cluster was heard under,
/// so speech the browser could not attribute (several people at once, a
/// participant without a tile) still gets a name once that voice has been
/// heard named. Held only while the meeting runs.
pub(crate) mod voice_names {
    use super::*;

    type Votes = HashMap<String, HashMap<String, u32>>;

    fn meetings() -> &'static parking_lot::Mutex<HashMap<String, Votes>> {
        static MAP: OnceLock<parking_lot::Mutex<HashMap<String, Votes>>> = OnceLock::new();
        MAP.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
    }

    pub(crate) fn observe(meeting_id: &str, voice: &str, name: &str) {
        let mut map = meetings().lock();
        *map.entry(meeting_id.to_string())
            .or_default()
            .entry(voice.to_string())
            .or_default()
            .entry(name.to_string())
            .or_insert(0) += 1;
    }

    /// The name a clear majority of the voice's named segments carried.
    pub(crate) fn name_for(meeting_id: &str, voice: &str) -> Option<String> {
        let map = meetings().lock();
        let votes = map.get(meeting_id)?.get(voice)?;
        let total: u32 = votes.values().sum();
        let (name, best) = votes.iter().max_by_key(|(_, v)| **v)?;
        (*best >= VOICE_NAME_MIN_VOTES && best * 2 > total).then(|| name.clone())
    }

    pub(crate) fn forget(meeting_id: &str) {
        meetings().lock().remove(meeting_id);
    }
}

// -----------------------------------------------------------------------------
// Stream pump with the <NO_RESPONSE> guard
// -----------------------------------------------------------------------------

/// Forwards flow deltas as protocol chunks. Text and audio are held back
/// until the first `EARLY_GUARD_MAX` bytes of text prove the answer is not
/// the silence marker; on the marker the execution is cancelled and nothing
/// that was held is released (no half-synthesised audio reaches the meeting).
pub(crate) async fn pump_stream(
    mut stream: BoxStream<'static, anyhow::Result<EnvelopeDelta>>,
    cancel: CancellationToken,
    emit: &impl Fn(StreamChunkType),
) -> PumpOutcome {
    let mut decided = false;
    let mut held_text = String::with_capacity(EARLY_GUARD_MAX + 16);
    let mut held_audio: Vec<Vec<u8>> = Vec::new();
    let mut held_audio_bytes = 0usize;
    let mut text_chunks = 0usize;
    let mut audio_chunks = 0usize;

    while let Some(item) = stream.next().await {
        match item {
            Ok(EnvelopeDelta::Llm(chunk)) => {
                if let Some(err) = chunk.error {
                    cancel.cancel();
                    return PumpOutcome::Failed(format!("llm: {err}"));
                }
                if chunk.text_delta.is_empty() {
                    continue;
                }
                if decided {
                    emit(StreamChunkType::TextDelta(chunk.text_delta));
                    text_chunks += 1;
                    continue;
                }
                held_text.push_str(&chunk.text_delta);
                if held_text.contains(NO_RESPONSE_MARKER) {
                    cancel.cancel();
                    return PumpOutcome::Silenced(SilenceReason::Marker);
                }
                if held_text.len() > EARLY_GUARD_MAX {
                    decided = true;
                    emit(StreamChunkType::TextDelta(std::mem::take(&mut held_text)));
                    text_chunks += 1;
                    held_audio_bytes = 0;
                    for pcm in held_audio.drain(..) {
                        emit(StreamChunkType::AudioChunk(pcm));
                        audio_chunks += 1;
                    }
                }
            }
            Ok(EnvelopeDelta::Audio(chunk)) => {
                if chunk.bytes_delta.is_empty() {
                    continue;
                }
                let pcm = match to_bot_pcm(chunk.bytes_delta, &chunk.mime, chunk.sample_rate) {
                    Ok(pcm) => pcm,
                    Err(e) => {
                        cancel.cancel();
                        return PumpOutcome::Failed(format!("tts audio: {e}"));
                    }
                };
                if pcm.is_empty() {
                    continue;
                }
                if decided {
                    emit(StreamChunkType::AudioChunk(pcm));
                    audio_chunks += 1;
                } else {
                    held_audio_bytes += pcm.len();
                    held_audio.push(pcm);
                    if held_audio_bytes > HELD_AUDIO_MAX_BYTES {
                        cancel.cancel();
                        return PumpOutcome::Failed(format!(
                            "held TTS audio exceeded {HELD_AUDIO_MAX_BYTES} bytes before the \
                             answer left the guard window"
                        ));
                    }
                }
            }
            Err(e) => {
                cancel.cancel();
                return PumpOutcome::Failed(e.to_string());
            }
        }
    }

    if !decided {
        // Short answer: the whole text fit inside the guard window.
        if held_text.contains(NO_RESPONSE_MARKER) {
            cancel.cancel();
            return PumpOutcome::Silenced(SilenceReason::Marker);
        }
        if held_text.trim().is_empty() {
            cancel.cancel();
            return PumpOutcome::Silenced(SilenceReason::NoText);
        }
        emit(StreamChunkType::TextDelta(std::mem::take(&mut held_text)));
        text_chunks += 1;
        for pcm in held_audio.drain(..) {
            emit(StreamChunkType::AudioChunk(pcm));
            audio_chunks += 1;
        }
    }
    PumpOutcome::Completed {
        text_chunks,
        audio_chunks,
    }
}

/// The bot plays raw 16 kHz mono 16-bit PCM straight into its microphone. A
/// TTS engine streams PCM at its own rate (24 or 44.1 kHz) or a WAV, and that
/// audio played at 16 kHz came out slowed down and deep; it is converted here.
fn to_bot_pcm(bytes: Vec<u8>, mime: &str, sample_rate: Option<u32>) -> anyhow::Result<Vec<u8>> {
    let samples: Vec<f32> = if bytes.starts_with(b"RIFF") {
        crate::stt::audio::decode_to_pcm_f32(&bytes)?
    } else if is_raw_pcm(mime) || mime.trim().is_empty() {
        let rate = sample_rate.unwrap_or(BOT_PCM_RATE);
        if rate == BOT_PCM_RATE {
            return Ok(bytes);
        }
        let pcm: Vec<f32> = bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();
        crate::stt::audio::resample_linear(&pcm, rate, BOT_PCM_RATE)
    } else {
        anyhow::bail!("unsupported TTS audio format '{mime}' for the meeting bot");
    };
    Ok(samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect())
}

/// Maps a dispatcher failure to the protocol error chunk. "No STT service" is
/// forwarded verbatim so the bot log shows the operator-facing message.
pub(crate) fn dispatch_error_chunk(e: &DispatchError) -> StreamChunkType {
    match e {
        DispatchError::SttServiceUnavailable => error_chunk(
            ErrorType::InternalError,
            &crate::error::CoreError::SttServiceUnavailable.to_string(),
        ),
        DispatchError::Denied { .. } => error_chunk(ErrorType::InvalidRequest, &e.to_string()),
        DispatchError::CompileFailed { .. } => {
            error_chunk(ErrorType::InvalidRequest, &e.to_string())
        }
        // The message starts with the stable `sla.overloaded` code and carries
        // the retry delay, so the bot can wait instead of retrying blindly.
        DispatchError::Overloaded { .. } | DispatchError::BackendBusy { .. } => {
            error_chunk(ErrorType::RateLimitExceeded, &e.to_string())
        }
        other => error_chunk(ErrorType::InternalError, &other.to_string()),
    }
}

/// Tells the bot which block of its flow is running, so its camera can show
/// it. Only the block type leaves Core: no ids, no content.
fn forward_flow_steps(
    scope: &str,
    tx: UnboundedSender<Vec<u8>>,
    request_id: String,
) -> tokio_util::task::AbortOnDropHandle<()> {
    use crate::flow_engine::dispatchers::progress::ProgressEvent;
    let mut rx = crate::flow_engine::progress_broker::global_broker().subscribe(scope);
    tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(stamped) => {
                    if let ProgressEvent::NodeStarted { node_type, .. } = stamped.event {
                        send_chunk(&tx, &request_id, StreamChunkType::FlowNodeStarted { node_type });
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }))
}

fn error_chunk(error_type: ErrorType, message: &str) -> StreamChunkType {
    StreamChunkType::Error(ErrorInfo {
        error_type,
        message: message.to_string(),
        details: None,
    })
}

fn send_chunk(tx: &UnboundedSender<Vec<u8>>, request_id: &str, chunk: StreamChunkType) {
    let frame = ModelStreamChunk {
        request_id: request_id.to_string(),
        chunk,
    };
    if let Ok(bytes) = crate::mesh::cbor::encode(&frame) {
        let _ = tx.send(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_standalone_wake_word_allows_a_meeting_reply() {
        assert!(calls_assistant(Some("doris"), "Cześć, DORIS!"));
        assert!(!calls_assistant(Some("doris"), "Jarvis, dżarwis, TentaFlow, SuperDoris"));
        assert!(!calls_assistant(Some("jarvis"), "Doris?"));
        assert!(calls_assistant(None, "Dżarwis."));
        assert!(calls_assistant(Some("jarvis"), "Cześć Jarvis, co u Ciebie słychać?"));
        assert!(calls_assistant(Some("jarvis"), "DŻARWIS!"));
        assert!(!calls_assistant(Some("jarvis"), "TentaFlow, czy mnie słyszysz?"));
        assert!(!calls_assistant(Some("jarvis"), "Opowiedz o Jarvisie i SuperJarvis."));
    }

    // ---- migration 131: session pipeline columns ----

    #[test]
    fn pipeline_meta_follows_envelope_contract() {
        let mut env = FlowEnvelope::empty();
        let p = SessionPipeline {
            stt_alias: "s".into(),
            llm_alias: "l".into(),
            tts_alias: "t".into(),
            assistant: Some("doris".into()),
            flow_id: "f".into(),
        };
        apply_pipeline_meta(&mut env, &p, "mtg", Some("pl"), true);
        assert!(env.wants_output_audio());
        assert_eq!(env.meta["model"], "l");
        assert_eq!(env.meta["stt_model"], "s");
        assert_eq!(env.meta["tts_model"], "t");
        assert_eq!(env.meta["assistant_voice"], "F5");
        let prompt = env.context.system_prompts.join(" ");
        assert!(prompt.contains("Doris") && prompt.contains("zrobiłam"));
        assert!(!prompt.contains("Jarvis"));
        assert_eq!(env.meta["language"], "pl");
        assert_eq!(env.meta["format"], "wav");
        apply_pipeline_meta(&mut env, &p, "mtg", None, false);
        assert!(!env.wants_output_audio());
    }
}
