// =============================================================================
// Plik: flow_engine/dispatchers_impl/tts_impl.rs
// Opis: TtsDispatcherImpl - wrapper nad
//       `ModelRuntimeExecutor::execute_tts`. Audio bytes lądują w `BlobStore`,
//       BlobRef wraca przez TtsResponse. Voice ma sensowny default ("alloy")
//       gdy adapter nie wymusi konkretnego - zgodne z OpenAI compat surface.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::BoxStream;
use std::sync::Arc;

use super::{build_user_context, ModelRuntimeSlot};
use crate::api::openai::types::TTSRequest;
use crate::flow_engine::blob_store::BlobStore;
use crate::flow_engine::dispatchers::{TtsDispatcher, TtsRequest, TtsResponse, TtsStreamChunk};
use crate::flow_engine::envelope::FinishReason;
use crate::services::runtime::context::ExecutionContext as RuntimeContext;
use crate::services::runtime::executor::TtsOutput;

/// Etap 3c: 100 ms PCM @ 16 kHz mono i16 = 16_000 * 0.1 * 2 bajty = 3200.
/// Spójne z legacy `routing/tts.rs::TTS_STREAM_CHUNK_BYTES`. Mniejsze
/// chunki = niższa first-audible latency, większy overhead per frame.
const TTS_STREAM_CHUNK_BYTES: usize = 3_200;

const DEFAULT_VOICE: &str = "alloy";

pub struct TtsDispatcherImpl {
    runtime: ModelRuntimeSlot,
    blobs: Arc<dyn BlobStore>,
}

impl TtsDispatcherImpl {
    pub fn new(runtime: ModelRuntimeSlot, blobs: Arc<dyn BlobStore>) -> Self {
        Self { runtime, blobs }
    }

    async fn execute(&self, req: TtsRequest, stream_pcm: bool) -> Result<TtsOutput> {
        if req.text.is_empty() {
            return Err(anyhow!("TtsDispatcher: empty text"));
        }

        let provenance = req.provenance.clone();
        let user = build_user_context(req.user_id, req.user_role.as_deref());
        let api_req = TTSRequest {
            model: req.model,
            input: req.text,
            voice: req.voice.unwrap_or_else(|| DEFAULT_VOICE.to_string()),
            response_format: req.format.clone(),
            speed: req.speed,
            language: req.language.clone(),
        };

        // §2.5 - the calling flow's stamp travels with the request; a fresh
        // runtime context here would report the nested dispatch as `system`.
        let mut rctx = RuntimeContext::new(user, provenance.origin, provenance.actor);
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.private_documents = provenance.private_documents;
        let runtime = self
            .runtime
            .read()
            .as_ref()
            .cloned()
            .ok_or_else(|| anyhow!("TtsDispatcher: ModelRuntimeExecutor not wired"))?;
        runtime
            .execute_tts(api_req, &mut rctx, stream_pcm)
            .await
            .map_err(|e| super::dispatcher_failure("TtsDispatcher", e.into_anyhow()))
    }
}

#[async_trait]
impl TtsDispatcher for TtsDispatcherImpl {
    async fn synthesize(&self, req: TtsRequest) -> Result<TtsResponse> {
        let TtsOutput::Complete(result) = self.execute(req, false).await? else {
            anyhow::bail!("Expected a complete TTS response");
        };
        let mime = format_to_mime(&result.format);
        let blob_ref = self.blobs.put(result.bytes, &mime).await?;

        Ok(TtsResponse {
            audio: blob_ref,
            mime,
            sample_rate: None,
        })
    }

    /// VoxCPM2 delivers PCM while decoding. Other engines provide complete files.
    async fn stream_synthesize(
        &self,
        req: TtsRequest,
    ) -> Result<BoxStream<'static, Result<TtsStreamChunk>>> {
        let cancel = req.cancel_token.clone();
        if matches!(req.model.as_str(), "voxcpm2" | "voxcpm2-q4-k") {
            use futures::StreamExt;
            let TtsOutput::Pcm(mut frames) = self.execute(req, true).await? else {
                anyhow::bail!("Expected a VoxCPM2 stream");
            };
            return Ok(Box::pin(async_stream::try_stream! {
                while let Some(frame) = tokio::select! {
                    _ = cancel.cancelled() => None,
                    frame = frames.next() => frame,
                } {
                    yield TtsStreamChunk {
                        choice_index: 0,
                        bytes_delta: frame?,
                        mime: "audio/pcm".into(),
                        sample_rate: Some(48_000),
                        finish_reason: None,
                        text: None,
                    };
                }
                if !cancel.is_cancelled() {
                    yield TtsStreamChunk {
                        choice_index: 0,
                        bytes_delta: Vec::new(),
                        mime: "audio/pcm".into(),
                        sample_rate: Some(48_000),
                        finish_reason: Some(FinishReason::Stop),
                        text: None,
                    };
                }
            }));
        }
        let response = self.synthesize(req).await?;
        let mut bytes = self.blobs.get(&response.audio).await?;

        // WAV header strip - pierwszy chunk z RIFF nagłówkiem byłby zaszumiony
        // gdyby klient łączył chunki bez separowania nagłówka. Etap 3c
        // wpina ten sam preprocessing co blocking synthesize: pierwszy chunk
        // musi być czystym PCM, inaczej klient słyszy klik z RIFF nagłówka.
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
            if let Ok(stripped) = strip_wav_header(&bytes) {
                bytes = stripped;
            }
        }

        let mime = response.mime;
        let sample_rate = response.sample_rate;

        let chunks: Vec<Vec<u8>> = bytes
            .chunks(TTS_STREAM_CHUNK_BYTES)
            .map(|c| c.to_vec())
            .collect();
        let total = chunks.len();
        if total == 0 {
            // Brak audio - zwracamy single Stop chunk z pustym payload
            // (klient widzi koniec stream'u natychmiast).
            let chunk = TtsStreamChunk {
                choice_index: 0,
                bytes_delta: Vec::new(),
                mime,
                sample_rate,
                finish_reason: Some(FinishReason::Stop),
                text: None,
            };
            return Ok(Box::pin(futures::stream::once(async move { Ok(chunk) })));
        }

        let stream = futures::stream::iter(chunks.into_iter().enumerate().map(
            move |(idx, chunk_bytes)| {
                let is_last = idx + 1 == total;
                Ok(TtsStreamChunk {
                    choice_index: 0,
                    bytes_delta: chunk_bytes,
                    mime: mime.clone(),
                    sample_rate,
                    finish_reason: if is_last {
                        Some(FinishReason::Stop)
                    } else {
                        None
                    },
                    text: None,
                })
            },
        ));

        // take_while: gdy cancel_token cancelled przed kolejnym chunk'iem,
        // EOF zamiast emit. Backend blocking synthesize już skończył przed
        // tym wpisem (limit 3c udokumentowany w planie).
        use futures::StreamExt;
        let cancellable = stream.take_while(move |_| {
            let cancelled = cancel.is_cancelled();
            async move { !cancelled }
        });
        Ok(Box::pin(cancellable))
    }
}

/// Strip WAV RIFF/WAVE container header, returning raw PCM payload.
/// Tolerant na opcjonalne LIST/INFO chunki przed `data`. Wymaga PCM16
/// container; inaczej Err - caller fallback'uje na całe bytes (z
/// nagłówkiem) jako jeden chunk.
fn strip_wav_header(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut cursor = 12usize;
    while cursor + 8 <= bytes.len() {
        let chunk_id = &bytes[cursor..cursor + 4];
        let chunk_size = u32::from_le_bytes(
            bytes[cursor + 4..cursor + 8]
                .try_into()
                .map_err(|_| anyhow!("WAV strip: bad chunk size"))?,
        ) as usize;
        let body = cursor + 8;
        if chunk_id == b"data" {
            return Ok(bytes[body..].to_vec());
        }
        cursor = body + chunk_size + (chunk_size & 1);
    }
    Err(anyhow!("WAV strip: brak data chunk"))
}

/// Mapuje format z `TtsExecutionResult.format` (nazwa kodeka albo
/// rozszerzenie) na MIME type. Embedded TTS zawsze emituje WAV; HTTP/QUIC
/// echo'ują requestowy format. Nieznane formaty traktujemy jako
/// `application/octet-stream`.
fn format_to_mime(format: &str) -> String {
    match format.to_ascii_lowercase().as_str() {
        "wav" | "audio/wav" | "audio/x-wav" => "audio/wav".into(),
        "mp3" | "mpeg" | "audio/mpeg" => "audio/mpeg".into(),
        "opus" | "audio/opus" => "audio/opus".into(),
        "aac" | "audio/aac" => "audio/aac".into(),
        "flac" | "audio/flac" => "audio/flac".into(),
        "pcm" | "audio/pcm" => "audio/pcm".into(),
        "ogg" | "audio/ogg" => "audio/ogg".into(),
        _ => "application/octet-stream".into(),
    }
}
