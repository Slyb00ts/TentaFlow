// =============================================================================
// Plik: routing/stream_helpers.rs
// Opis: Wspoldzielone helpery konwertujace backendowe stream chunki (QUIC
//       ModelStreamChunk, HTTP SSE) na ChatCompletionChunk. Uzywane przez
//       routing/streaming.rs oraz flow_engine::adapters::llm.
// =============================================================================

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::stream::StreamExt;
use futures::Stream;

use crate::api::openai::types::{
    ChatCompletionChunk, ChunkChoice, Delta, FunctionCallDelta, ToolCallDelta,
};
use crate::error::Result;
use tentaflow_protocol::{ModelStreamChunk, StreamChunkType, ToolCallDeltaChunk};

/// Konwertuje strumien QUIC ModelStreamChunk na strumien ChatCompletionChunk
/// zgodny z OpenAI SSE. Pierwszy chunk dostaje role=assistant; dalsze delta-only.
/// `Done` mapuje sie na chunk z `finish_reason="stop"`. `Metadata` jest pomijana.
pub fn quic_stream_to_openai_chunks<S>(
    quic_stream: S,
    model_name: String,
) -> Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>>
where
    S: Stream<Item = std::result::Result<ModelStreamChunk, crate::error::CoreError>>
        + Send
        + 'static,
{
    let chat_id = format!("chatcmpl-{}", uuid::Uuid::new_v4());
    let created = chrono::Utc::now().timestamp() as u64;
    let is_first = Arc::new(AtomicBool::new(true));

    let converted = quic_stream.filter_map(move |chunk_result| {
        let chat_id = chat_id.clone();
        let model_name = model_name.clone();
        let is_first = is_first.clone();

        async move {
            match chunk_result {
                Ok(stream_chunk) => match stream_chunk.chunk {
                    StreamChunkType::TextDelta(text) => {
                        let first = is_first.swap(false, Ordering::SeqCst);
                        Some(Ok(make_chunk(
                            chat_id,
                            created,
                            model_name,
                            first,
                            Some(text),
                            None,
                            None,
                            None,
                        )))
                    }
                    StreamChunkType::ReasoningDelta(reasoning) => {
                        let first = is_first.swap(false, Ordering::SeqCst);
                        Some(Ok(make_chunk(
                            chat_id,
                            created,
                            model_name,
                            first,
                            None,
                            Some(reasoning),
                            None,
                            None,
                        )))
                    }
                    StreamChunkType::ToolCallDelta(tc) => {
                        let first = is_first.swap(false, Ordering::SeqCst);
                        Some(Ok(make_chunk(
                            chat_id,
                            created,
                            model_name,
                            first,
                            None,
                            None,
                            Some(vec![protocol_tool_call_delta_to_openai(tc)]),
                            None,
                        )))
                    }
                    StreamChunkType::Done { final_metrics: _ } => Some(Ok(make_chunk(
                        chat_id,
                        created,
                        model_name,
                        false,
                        None,
                        None,
                        None,
                        Some("stop".to_string()),
                    ))),
                    StreamChunkType::Error(err) => Some(Err(anyhow::anyhow!(
                        "stream error {:?}: {}",
                        err.error_type,
                        err.message
                    ))),
                    _ => None,
                },
                Err(e) => Some(Err(anyhow::Error::from(e))),
            }
        }
    });

    Box::pin(converted)
}

/// Maps the protocol-level tool-call fragment onto the OpenAI chunk shape.
/// `type` is only stamped on the fragment that opens a slot (carries the
/// id), mirroring OpenAI's wire behaviour.
pub fn protocol_tool_call_delta_to_openai(tc: ToolCallDeltaChunk) -> ToolCallDelta {
    let function = if tc.function_name.is_none() && tc.arguments_delta.is_none() {
        None
    } else {
        Some(FunctionCallDelta {
            name: tc.function_name,
            arguments: tc.arguments_delta,
        })
    };
    ToolCallDelta {
        index: tc.index,
        tool_type: tc.id.is_some().then(|| "function".to_string()),
        id: tc.id,
        function,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_chunk(
    id: String,
    created: u64,
    model: String,
    first: bool,
    content: Option<String>,
    reasoning: Option<String>,
    tool_calls: Option<Vec<ToolCallDelta>>,
    finish_reason: Option<String>,
) -> ChatCompletionChunk {
    ChatCompletionChunk {
        id,
        object: "chat.completion.chunk".to_string(),
        created,
        model,
        choices: vec![ChunkChoice {
            index: 0,
            delta: Delta {
                role: if first {
                    Some("assistant".to_string())
                } else {
                    None
                },
                content,
                reasoning_content: reasoning,
                tool_calls,
            },
            finish_reason,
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
        perf: None,
    }
}
