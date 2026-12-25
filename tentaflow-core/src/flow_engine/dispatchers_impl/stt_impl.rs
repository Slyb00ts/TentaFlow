// =============================================================================
// Plik: flow_engine/dispatchers_impl/stt_impl.rs
// Opis: SttDispatcherImpl - wrapper nad
//       `services::runtime::executor::ModelRuntimeExecutor::execute_stt`.
//       Stage 3d-0b: D4 invariant relaxed. Capability dispatcher impl
//       woła executor (parity z LLM/TTS/Embeddings) - single source of
//       truth backend dispatch. Audio bytes pobieramy z BlobStore i
//       budujemy `TranscriptionRequest` przekazywany do executor'a.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::sync::Arc;

use super::{build_user_context, ModelRuntimeSlot};
use crate::api::openai::types::{SttRequestOptions, TranscriptionRequest};
use crate::flow_engine::blob_store::BlobStore;
use crate::flow_engine::dispatchers::{SttDispatcher, SttRequest, SttResponse};
use crate::services::runtime::context::ExecutionContext as RuntimeContext;
use crate::services::runtime::executor::ExecutorError;

pub struct SttDispatcherImpl {
    runtime: ModelRuntimeSlot,
    blobs: Arc<dyn BlobStore>,
}

impl SttDispatcherImpl {
    pub fn new(runtime: ModelRuntimeSlot, blobs: Arc<dyn BlobStore>) -> Self {
        Self { runtime, blobs }
    }
}

#[async_trait]
impl SttDispatcher for SttDispatcherImpl {
    async fn transcribe(&self, req: SttRequest) -> Result<SttResponse> {
        let runtime = self
            .runtime
            .read()
            .as_ref()
            .cloned()
            .ok_or_else(|| anyhow!("SttDispatcher: ModelRuntimeExecutor not wired"))?;

        let bytes = self.blobs.get(&req.audio).await?;
        let file: Arc<[u8]> = bytes.into();

        let mime = req.audio.mime.clone();
        let filename = blob_filename(&req.audio.id, &mime);

        let provenance = req.provenance.clone();
        let user = build_user_context(req.user_id, req.user_role.as_deref());
        let api_req = TranscriptionRequest {
            file,
            filename,
            model: req.model,
            language: req.language,
            prompt: req.prompt,
            response_format: req.response_format,
            temperature: req.temperature,
            timestamp_granularities: None,
            no_speech_threshold: None,
            avg_logprob_threshold: None,
            compression_ratio_threshold: None,
            options: SttRequestOptions {
                language_preferred: req.language_preferred,
                ..Default::default()
            },
        };

        // §2.5 - the calling flow's stamp travels with the request; a fresh
        // runtime context here would report the nested dispatch as `system`.
        let mut rctx = RuntimeContext::new(user, provenance.origin, provenance.actor);
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.private_documents = provenance.private_documents;
        rctx.exact_model = provenance.exact_model;
        if rctx.origin == crate::flow_engine::dispatcher::FlowOrigin::Meeting {
            if let Some(recognized) = req.recognized {
                if let Some(mut capture) = crate::ml_studio::speech::Capture::begin(&rctx, &api_req) {
                    let primary = recognized.clone();
                    // The comparison runs off the reply path. Only an opted-in
                    // meeting sends the same audio to the configured STT alias.
                    tokio::spawn(async move {
                        let reference = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            runtime.transcribe_uncorrected(api_req, &mut rctx),
                        ).await;
                        let comparison = match reference {
                            Ok(Ok(response)) => Some(response.text),
                            _ => {
                                tracing::warn!("Meeting STT comparison unavailable");
                                None
                            }
                        };
                        capture.set_streaming_result(primary.model, comparison);
                        capture.save(&primary.text, primary.language.as_deref());
                    });
                }
                return Ok(SttResponse {
                    text: recognized.text,
                    detected_language: recognized.language,
                    ..Default::default()
                });
            }
        }
        // Keep "no STT service" typed (downcastable) through the flow engine
        // so the HTTP edge can answer 503 instead of a generic 500.
        let response = runtime
            .execute_stt(api_req, &mut rctx)
            .await
            .map_err(|e| match e {
                ExecutorError::SttServiceUnavailable => {
                    anyhow::Error::from(crate::error::CoreError::SttServiceUnavailable)
                        .context("SttDispatcher execute_stt")
                }
                other => {
                    super::dispatcher_failure("SttDispatcher execute_stt", other.into_anyhow())
                }
            })?;

        // Verbose pola serializujemy do JSON żeby przeszły przez SttResponse
        // (envelope artifacts) bez rozszerzania publicznego API
        // dispatcher'a o pełny TranscriptionSegment shape.
        let segments_json = response
            .segments
            .as_ref()
            .and_then(|segs| serde_json::to_string(segs).ok());
        let speakers_json = response
            .speakers
            .as_ref()
            .and_then(|sp| serde_json::to_string(sp).ok());

        Ok(SttResponse {
            text: response.text,
            detected_language: response.language,
            duration: response.duration,
            segments_json,
            speakers_json,
        })
    }
}

/// Buduje pseudo-nazwę pliku dla SttRuntime - engine używa tylko rozszerzenia
/// w logach/format detection. BlobRef.id (uuid) wystarcza za stable handle.
fn blob_filename(id: &str, mime: &str) -> String {
    let ext = match mime {
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/webm" => "webm",
        _ => "bin",
    };
    format!("{id}.{ext}")
}
