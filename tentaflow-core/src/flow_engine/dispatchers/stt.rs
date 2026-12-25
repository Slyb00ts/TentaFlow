// =============================================================================
// Plik: flow_engine/dispatchers/stt.rs
// Opis: SttDispatcher - wrapper nad services/stt/runtime.rs::transcribe.
//       Adapter STT dostaje audio blob, zwraca tekst. Język opcjonalny -
//       silnik może auto-detect (np. Whisper).
// =============================================================================

use anyhow::Result;
use async_trait::async_trait;

use crate::flow_engine::blob_store::BlobRef;
use crate::flow_engine::dispatcher::CallProvenance;

/// What a model had made of the audio before the run started. That call is on record already, so
/// it is not made again.
#[derive(Clone, PartialEq, Eq)]
pub struct Recognition {
    /// The model the call is on record under.
    pub model: String,
    pub language: Option<String>,
    pub text: String,
}

/// The text is what people said, so it never reaches a log.
impl std::fmt::Debug for Recognition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recognition")
            .field("model", &self.model)
            .field("language", &self.language)
            .finish_non_exhaustive()
    }
}

/// No `Default`: `provenance` must be stated by the caller, and a defaulted
/// stamp is exactly the silent `system` value §2.5 forbids.
#[derive(Debug, Clone)]
pub struct SttRequest {
    pub model: String,
    pub audio: BlobRef,
    /// What is already known to be said in this audio. The block takes it from
    /// `RunSettle::heard`, which only Core fills.
    pub recognized: Option<Recognition>,
    pub language: Option<String>,
    /// See `SttRequestOptions::language_preferred`.
    pub language_preferred: bool,
    /// Stage 3d-0b-4-fix: prompt/temperature/response_format propagacja z
    /// API request przez flow envelope do backendu (whisper.cpp).
    pub prompt: Option<String>,
    pub temperature: Option<f32>,
    /// "json" | "text" | "verbose_json" | "srt" | "vtt" - backend gateway.
    /// Dla verbose_json adapter wypełnia language/duration/segments na
    /// envelope artifacts.
    pub response_format: Option<String>,
    pub user_id: Option<String>,
    pub user_role: Option<String>,
    /// §2.5 - server-minted provenance of the flow this call belongs to, copied
    /// from the node's `ExecutionContext`. Threaded for the same reason as
    /// `flow_depth`: the runtime context the dispatcher builds re-enters the
    /// executor, and an alias resolving onto a flow surface starts THAT flow
    /// with this stamp. Not derived from request content.
    pub provenance: CallProvenance,
}

#[derive(Debug, Clone, Default)]
pub struct SttResponse {
    pub text: String,
    pub detected_language: Option<String>,
    /// Stage 3d-0b-4-fix: verbose pola propagowane gdy backend je zwrócił.
    /// Adapter STT zapisuje do envelope artifacts żeby
    /// `flow_outcome_to_stt_response` mógł odbudować TranscriptionResponse.
    pub duration: Option<f32>,
    pub segments_json: Option<String>,
    pub speakers_json: Option<String>,
}

#[async_trait]
pub trait SttDispatcher: Send + Sync {
    async fn transcribe(&self, req: SttRequest) -> Result<SttResponse>;
}
