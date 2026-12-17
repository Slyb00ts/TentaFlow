// =============================================================================
// File: protocol/inference.rs - inference host-function ABI payloads
// Purpose: single source of truth for the CBOR request/response structs of the
// LLM host functions (`llm_generate`, `llm_generate_stream_start`,
// `llm_generate_stream_next`), the panel
// stream binding (`ui_stream_bind_llm_v1` / `ui_stream_cancel_v1`) and the STT
// host function (`stt_transcribe_v1`). Shared verbatim by the core host
// (decode input / encode output) and the addon SDK (encode input / decode
// output) so the wire format cannot drift between the two.
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::ui::bind::StatePath;

// -----------------------------------------------------------------------------
// LLM generation
// -----------------------------------------------------------------------------

wire_enum! {
    /// What `llm_generate` produces: a chat answer or an embedding vector.
    pub enum LlmTask {
        Chat = 0 => "chat",
        Embedding = 1 => "embedding",
    }
}

/// Options of `llm_generate` / `llm_generate_stream_start`. Every field is
/// optional; an absent one keeps the backend default.
///
/// * `task` - absent means `Chat`; `Embedding` is refused by the stream start.
/// * `system` - a non-empty system prompt turns the request into
///   `[system, user]` (capped by the host).
/// * `reasoning` - the model's reasoning level (`none`/`off` disables it). The
///   levels a model offers are its own, so this stays text.
/// * `dimensions` - embedding size (embedding task only).
/// * `collection_id`, `top_k` - the only call options copied into the meta of
///   a flow that answers the call.
#[derive(Debug, Clone, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LlmOptions {
    #[n(0)]
    pub task: Option<LlmTask>,
    #[n(1)]
    pub system: Option<String>,
    #[n(2)]
    pub temperature: Option<f64>,
    #[n(3)]
    pub max_tokens: Option<u32>,
    #[n(4)]
    pub top_p: Option<f64>,
    #[n(5)]
    pub reasoning: Option<String>,
    #[n(6)]
    pub dimensions: Option<u32>,
    #[n(7)]
    pub collection_id: Option<String>,
    #[n(8)]
    pub top_k: Option<u32>,
}

/// Input of `llm_generate` and `llm_generate_stream_start`. `model` absent
/// routes to the default model; an alias name passes the alias gate, a raw
/// model name needs the `llm_model` permission.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LlmGenerateInput {
    #[n(0)]
    pub prompt: String,
    #[n(1)]
    pub model: Option<String>,
    #[n(2)]
    pub options: LlmOptions,
}

/// Output of `llm_generate`: `text` for the chat task, `embedding` for the
/// embedding task.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LlmGenerateOutput {
    #[n(0)]
    pub text: Option<String>,
    #[n(1)]
    pub embedding: Option<Vec<f32>>,
}

// -----------------------------------------------------------------------------
// LLM streaming
// -----------------------------------------------------------------------------

wire_enum! {
    /// Why an LLM stream ended. A backend reason outside this set reads as
    /// `Stop`, the way Core reads it for a panel-bound stream.
    pub enum LlmFinishReason {
        Stop = 0 => "stop",
        Length = 1 => "length",
        ContentFilter = 2 => "content_filter",
        ToolCalls = 3 => "tool_calls",
        Error = 4 => "error",
    }
}

impl LlmFinishReason {
    /// Reads the finish reason an OpenAI-compatible backend reports.
    pub fn from_backend(reason: &str) -> Self {
        match reason {
            "length" => Self::Length,
            "content_filter" => Self::ContentFilter,
            "tool_calls" | "function_call" => Self::ToolCalls,
            _ => Self::Stop,
        }
    }
}

/// Input for `llm_generate_stream_next`. `callback_id` is the handle returned
/// by `llm_generate_stream_start` (> 0). `timeout_ms` bounds the blocking wait
/// for the FIRST chunk of the batch; it is clamped to the host ceiling
/// (30 000 ms) after decode. Once at least one chunk arrived the host drains
/// everything already queued without further waiting (batch semantics).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LlmStreamNextInput {
    #[n(0)]
    pub callback_id: i32,
    #[n(1)]
    pub timeout_ms: u64,
}

/// Output of `llm_generate_stream_next`.
///
/// * `chunks` - zero or more text deltas, in generation order. Empty with
///   `finished == false` means the wait timed out (poll again).
/// * `finished` - the stream ended; the callback_id is invalid afterwards.
/// * `finish_reason` - populated on the final batch.
/// * `error` - populated instead of further chunks when generation failed;
///   always accompanied by `finished == true`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LlmStreamNextOutput {
    #[n(0)]
    pub chunks: Vec<String>,
    #[n(1)]
    pub finished: bool,
    #[n(2)]
    pub finish_reason: Option<LlmFinishReason>,
    #[n(3)]
    pub error: Option<String>,
}

// -----------------------------------------------------------------------------
// Panel stream binding
// -----------------------------------------------------------------------------

/// Input for `ui_stream_bind_llm_v1`: hands the LLM stream `callback_id` to
/// Core, which writes it into the calling panel's state instead of the addon
/// pulling batches. While it streams, `text_path` holds the whole answer so
/// far and `flag_path` is `true`; at the end `flag_path` becomes `false`.
///
/// `citation_sources`: number of numbered sources the prompt gave the model.
/// When set, a `[n]` citation marker whose `n` lies outside `1..=count` is
/// removed from the text (a marker split across chunks is handled); `None`
/// leaves the text untouched.
///
/// `on_complete`: a host-only action of the calling panel - one the panel does
/// NOT declare, so only Core can run it. When the stream ends on its own (end,
/// backend error, text cap, stall, deadline) Core runs it on that panel with
/// `text` (the final, filtered text) and `finish_reason`, so the addon can
/// persist the answer without holding the stream; when a newer binding takes
/// over its text path it runs with the partial text and `replaced`. An ending
/// the addon or the page caused (cancel, a newer call of the action, panel
/// closed) does not run it. Fields are append-only.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct UiStreamBindLlmInput {
    #[n(0)]
    pub callback_id: i32,
    #[n(1)]
    pub text_path: StatePath,
    #[n(2)]
    pub flag_path: StatePath,
    #[n(3)]
    pub citation_sources: Option<u32>,
    #[n(4)]
    pub on_complete: Option<String>,
}

/// Input for `ui_stream_cancel_v1`: ends the binding that writes `text_path`
/// on the calling connection's panel.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct UiStreamCancelInput {
    #[n(0)]
    pub text_path: StatePath,
}

// -----------------------------------------------------------------------------
// STT
// -----------------------------------------------------------------------------

/// Input for `stt_transcribe_v1`. `audio` carries the encoded audio inline
/// (WAV/Opus/MP3 - anything the STT backend accepts); the host enforces the
/// `PayloadKind::AudioInline` ceiling (25 MiB) before copying. `model` empty /
/// absent routes to the default local STT engine (same fallback as
/// `/v1/audio/transcriptions` without a model).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SttTranscribeInput {
    #[cbor(n(0), with = "minicbor::bytes")]
    pub audio: Vec<u8>,
    #[n(1)]
    pub mime: String,
    #[n(2)]
    pub sample_rate: Option<u32>,
    #[n(3)]
    pub model: Option<String>,
    #[n(4)]
    pub language: Option<String>,
    #[n(5)]
    pub prompt: Option<String>,
}

/// Output of `stt_transcribe_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SttTranscribeOutput {
    #[n(0)]
    pub text: String,
    #[n(1)]
    pub detected_language: Option<String>,
    #[n(2)]
    pub duration_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip<T>(value: &T)
    where
        T: Encode<()> + for<'b> Decode<'b, ()> + PartialEq + std::fmt::Debug,
    {
        let bytes = minicbor::to_vec(value).expect("encode");
        let decoded: T = minicbor::decode(&bytes).expect("decode");
        assert_eq!(&decoded, value);
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    // Same line as `llm_generate_input` in
    // tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt.
    const LLM_GENERATE_GOLDEN: &str =
        "a3006348656a01677261672d6c6c6d02a50000016942652074657273652e02fb3fd0000000000000031902bc05646e6f6e65";

    /// The C# SDK writes this input by hand; a float, a nested options map
    /// and a numeric task must come out byte-equal on both sides.
    #[test]
    fn llm_generate_input_matches_the_dotnet_golden() {
        let input = LlmGenerateInput {
            prompt: "Hej".into(),
            model: Some("rag-llm".into()),
            options: LlmOptions {
                task: Some(LlmTask::Chat),
                system: Some("Be terse.".into()),
                temperature: Some(0.25),
                max_tokens: Some(700),
                reasoning: Some("none".into()),
                ..Default::default()
            },
        };
        let bytes = minicbor::to_vec(&input).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        assert_eq!(hex(&bytes), LLM_GENERATE_GOLDEN);
        roundtrip(&input);
    }

    #[test]
    fn ui_stream_inputs_roundtrip_and_match_the_dotnet_golden() {
        use crate::protocol::ui::bind::PathSegment;
        let input = UiStreamBindLlmInput {
            callback_id: 7,
            text_path: StatePath::new(vec![
                PathSegment::Key("answer".into()),
                PathSegment::Key("text".into()),
            ]),
            flag_path: StatePath::new(vec![PathSegment::Key("streaming".into())]),
            citation_sources: Some(4),
            on_complete: Some("search_done".into()),
        };
        roundtrip(&input);
        let bytes = minicbor::to_vec(&input).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        // Same line as `ui_stream_bind_input` in
        // tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt.
        assert_eq!(hex, UI_STREAM_BIND_GOLDEN);

        let without = UiStreamBindLlmInput {
            citation_sources: None,
            on_complete: None,
            ..input
        };
        roundtrip(&without);
        roundtrip(&UiStreamCancelInput {
            text_path: StatePath::new(vec![PathSegment::Key("answer".into())]),
        });
    }

    const UI_STREAM_BIND_GOLDEN: &str =
        "a50007018266616e73776572647465787402816973747265616d696e670304046b7365617263685f646f6e65";
}
