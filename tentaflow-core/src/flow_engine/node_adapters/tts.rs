// =============================================================================
// Plik: flow_engine/node_adapters/tts.rs
// Opis: TtsNodeAdapter - JEDEN node TTS obsługujący oba tryby:
//   * blocking (NodeAdapter): cały tekst → audio za jednym razem.
//   * streaming (StreamingNodeAdapter): konsumuje stream LLM, buforuje tokeny w
//     całe zdania, czyści (ctx.tts_cleaning) i syntetyzuje audio per zdanie -
//     pierwsze audio dociera po pierwszym zdaniu (niska latencja). W tym czasie
//     już zbiera kolejne zdanie. `forward_text=true` przepuszcza też oryginalny
//     tekst (do bąbla) obok audio. Oba tryby robią cleaning, więc osobny node
//     `tts_clean` nie jest wymagany przy używaniu samego TTS.
// Tekst źródłowy trafia do artifacts['source_text'] (blocking) dla downstream.
// Gdy envelope.meta[META_OUTPUT_AUDIO] != "true" node jest przezroczysty:
// tekst/delty LLM płyną 1:1 bez cleaningu i bez rozwiązywania modelu TTS.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::debug;

use crate::flow_engine::dispatchers::TtsRequest;
use crate::flow_engine::envelope::{
    ArtifactProvenance, AudioStreamChunk, EnvelopeDelta, EnvelopeDeltaKind, FinishReason,
    FlowEnvelope, FlowValue, NodeInput,
};
use crate::flow_engine::node_adapter::{
    ExecutionContext, NodeAdapter, PortSpec, StreamingNodeAdapter,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "tts";

/// Sentence terminators dla per-zdanie batching w trybie streaming.
const SENTENCE_TERMINATORS: &[char] = &['.', '!', '?', '…', ';', '\n'];

/// Maks znaków bufora przed forced flush gdy zdanie nie ma terminatora.
const DEFAULT_MAX_BUFFER_CHARS: usize = 1000;

/// Byte length of the longest prefix of `buffer` that ends a sentence: a
/// terminator followed by whitespace, or a newline. A terminator with nothing
/// after it yet is not an end: model tokens cut "mamom.pl" or "3.14" after the
/// dot, and synthesizing at that point spoke half a word in each chunk.
fn sentence_prefix_len(buffer: &str) -> usize {
    let mut end = 0;
    let mut chars = buffer.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\n' {
            end = i + 1;
        } else if SENTENCE_TERMINATORS.contains(&c) {
            if let Some(&(_, next)) = chars.peek() {
                if next.is_whitespace() {
                    end = i + c.len_utf8();
                }
            }
        }
    }
    end
}

pub struct TtsNodeAdapter;

impl TtsNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_model(node: &FlowNode, envelope: &FlowEnvelope) -> Result<String> {
        if let Some(m) = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        if let Some(m) = envelope
            .meta
            .get("tts_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        Err(anyhow!(
            "tts adapter: no model - node config 'model' nor envelope.meta['tts_model']"
        ))
    }

    /// Priorytet `node.config` > `envelope.meta`.
    fn pick_optional_str(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<String> {
        if let Some(s) = node
            .config
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
        envelope
            .meta
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }

    fn pick_optional_f32(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<f32> {
        if let Some(n) = node.config.get(key).and_then(|v| v.as_f64()) {
            return Some(n as f32);
        }
        envelope
            .meta
            .get(key)
            .and_then(|v| v.as_f64())
            .map(|n| n as f32)
    }
}

impl Default for TtsNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for TtsNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("full", FlowDataType::Audio),
            PortSpec::new("stream", FlowDataType::Audio),
        ]
    }

    fn produced_artifacts(&self) -> &[(&'static str, FlowDataType)] {
        &[("source_text", FlowDataType::Text)]
    }

    /// Blocking: cały tekst → cleaning → synteza → Audio za jednym razem.
    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("tts adapter: missing input edge"))?;
        let envelope = &input.envelope;

        // Pass-through is decided before any model lookup so a text-only
        // caller never depends on a TTS service being configured.
        if !envelope.wants_output_audio() {
            return match &envelope.payload {
                FlowValue::Text(_) => Ok((**envelope).clone()),
                other => Err(anyhow!(
                    "tts adapter: payload must be Text, got {}",
                    other.kind()
                )),
            };
        }

        let text = match &envelope.payload {
            FlowValue::Text(t) if !t.is_empty() => t.clone(),
            FlowValue::Text(_) | FlowValue::Empty => {
                return Err(anyhow!("tts adapter: empty input text"));
            }
            other => {
                return Err(anyhow!(
                    "tts adapter: payload must be Text, got {}",
                    other.kind()
                ));
            }
        };

        let language = Self::pick_optional_str(node, envelope, "language");
        let cleaned = ctx
            .tts_cleaning
            .clean(&text, language.as_deref())
            .await
            .map_err(|e| anyhow!("tts adapter cleaning: {e}"))?;

        let req = TtsRequest {
            model: Self::pick_model(node, envelope)?,
            text: cleaned,
            voice: Self::pick_optional_str(node, envelope, "voice"),
            format: Self::pick_optional_str(node, envelope, "format"),
            language,
            speed: Self::pick_optional_f32(node, envelope, "speed"),
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            cancel_token: ctx.cancel_token.clone(),
            // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
            provenance: ctx.provenance(),
        };

        let response = ctx
            .tts
            .synthesize(req)
            .await
            .map_err(|e| anyhow!("tts adapter: dispatcher failed: {e}"))?;

        let mut out: FlowEnvelope = (**envelope).clone();
        out.payload = FlowValue::Audio {
            blob_ref: response.audio,
            mime: response.mime,
            sample_rate: response.sample_rate,
        };
        out.put_artifact(
            "source_text",
            FlowValue::Text(text),
            ArtifactProvenance {
                producer_node_id: node.id.clone(),
                producer_node_type: NODE_TYPE.to_string(),
                timestamp_ms: ctx.clock.now_ms(),
            },
        )
        .map_err(|e| anyhow!("tts adapter: {e}"))?;
        Ok(out)
    }
}

/// Streaming: LLM stream → audio per zdanie. Buforuje text_delta do granicy
/// zdania, czyści i syntetyzuje, emituje `EnvelopeDelta::Audio`. `forward_text`
/// dodatkowo przepuszcza oryginalne delty tekstu (do bąbla). Cancel sprawdzany
/// przed każdym blocking await.
#[async_trait]
impl StreamingNodeAdapter for TtsNodeAdapter {
    fn stream_input_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }
    fn stream_output_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Audio
    }

    async fn process_stream(
        &self,
        node: &FlowNode,
        upstream: BoxStream<'static, Result<EnvelopeDelta>>,
        seed_envelope: Arc<FlowEnvelope>,
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        // Pass-through is decided before any model lookup so a text-only
        // caller never depends on a TTS service being configured.
        if !seed_envelope.wants_output_audio() {
            return Ok(upstream);
        }
        let max_buffer_chars = node
            .config
            .get("max_buffer_chars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_BUFFER_CHARS);
        let forward_text = node
            .config
            .get("forward_text")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let model = Self::pick_model(node, &seed_envelope)?;
        let voice = Self::pick_optional_str(node, &seed_envelope, "voice");
        let format = Self::pick_optional_str(node, &seed_envelope, "format");
        let language = Self::pick_optional_str(node, &seed_envelope, "language");
        let speed = Self::pick_optional_f32(node, &seed_envelope, "speed");
        let user_id = ctx.user_id.clone();
        let user_role = ctx.user_role.clone();
        // §2.5 - captured once for the whole stream: the node's own stamp.
        let provenance = ctx.provenance();
        let cancel = ctx.cancel_token.clone();
        let tts = ctx.tts.clone();
        let cleaning = ctx.tts_cleaning.clone();
        let blobs = ctx.blobs.clone();

        // forward_text: tee upstream na text passthrough + audio source.
        let (upstream, text_stream): (
            BoxStream<'static, Result<EnvelopeDelta>>,
            Option<BoxStream<'static, Result<EnvelopeDelta>>>,
        ) = if forward_text {
            let (text_tx, text_rx) = mpsc::channel::<Result<EnvelopeDelta>>(64);
            let (audio_tx, audio_rx) = mpsc::channel::<Result<EnvelopeDelta>>(64);
            let cancel_tee = cancel.clone();
            tokio::spawn(async move {
                let mut up = upstream;
                while let Some(item) = up.next().await {
                    if cancel_tee.is_cancelled() {
                        break;
                    }
                    match item {
                        Ok(EnvelopeDelta::Llm(chunk)) => {
                            if text_tx
                                .send(Ok(EnvelopeDelta::Llm(chunk.clone())))
                                .await
                                .is_err()
                            {
                                break;
                            }
                            if audio_tx.send(Ok(EnvelopeDelta::Llm(chunk))).await.is_err() {
                                break;
                            }
                        }
                        Ok(other) => {
                            if audio_tx.send(Ok(other)).await.is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            let _ = audio_tx.send(Err(anyhow!("{e}"))).await;
                            break;
                        }
                    }
                }
            });
            let audio_src = futures::stream::unfold(audio_rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            })
            .boxed();
            let text_src = futures::stream::unfold(text_rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            })
            .boxed();
            (audio_src, Some(text_src))
        } else {
            (upstream, None)
        };

        let stream = futures::stream::unfold(
            (
                upstream,
                HashMap::<u32, String>::new(),
                max_buffer_chars,
                false, // eof
                false, // emitted_final
            ),
            move |(mut upstream, mut buffers, max_chars, mut eof, mut emitted_final)| {
                let model = model.clone();
                let voice = voice.clone();
                let format = format.clone();
                let language = language.clone();
                let user_id = user_id.clone();
                let user_role = user_role.clone();
                let provenance = provenance.clone();
                let cancel = cancel.clone();
                let tts = tts.clone();
                let cleaning = cleaning.clone();
                let blobs = blobs.clone();
                async move {
                    loop {
                        if cancel.is_cancelled() {
                            return None;
                        }
                        if eof {
                            if let Some(idx) = buffers.keys().next().copied() {
                                let text = buffers.remove(&idx).unwrap();
                                if !text.is_empty() {
                                    match synthesize_chunk(
                                        &text,
                                        &model,
                                        voice.clone(),
                                        format.clone(),
                                        language.clone(),
                                        speed,
                                        user_id.clone(),
                                        user_role.clone(),
                                        provenance.clone(),
                                        cancel.clone(),
                                        &tts,
                                        &cleaning,
                                        &blobs,
                                        false,
                                        idx,
                                    )
                                    .await
                                    {
                                        Ok(Some(audio)) => {
                                            return Some((
                                                Ok(EnvelopeDelta::Audio(audio)),
                                                (upstream, buffers, max_chars, eof, emitted_final),
                                            ));
                                        }
                                        Ok(None) => continue,
                                        Err(e) => {
                                            return Some((
                                                Err(e),
                                                (upstream, buffers, max_chars, eof, emitted_final),
                                            ));
                                        }
                                    }
                                }
                                continue;
                            }
                            if !emitted_final {
                                emitted_final = true;
                                let final_chunk = AudioStreamChunk {
                                    choice_index: 0,
                                    bytes_delta: Vec::new(),
                                    mime: format.clone().unwrap_or_else(|| "audio/wav".into()),
                                    sample_rate: None,
                                    finish_reason: Some(FinishReason::Stop),
                                    text: None,
                                };
                                return Some((
                                    Ok(EnvelopeDelta::Audio(final_chunk)),
                                    (upstream, buffers, max_chars, eof, emitted_final),
                                ));
                            }
                            return None;
                        }
                        match upstream.next().await {
                            Some(Ok(EnvelopeDelta::Llm(chunk))) => {
                                let idx = chunk.choice_index;
                                let buffer = buffers.entry(idx).or_default();
                                buffer.push_str(&chunk.text_delta);
                                let over_cap = buffer.len() >= max_chars;
                                let has_finish = chunk.finish_reason.is_some();
                                let ready = if over_cap || has_finish {
                                    buffer.len()
                                } else {
                                    sentence_prefix_len(buffer)
                                };
                                if ready > 0 {
                                    let rest = buffer.split_off(ready);
                                    let drained = std::mem::replace(buffer, rest);
                                    if drained.is_empty() {
                                        continue;
                                    }
                                    match synthesize_chunk(
                                        &drained,
                                        &model,
                                        voice.clone(),
                                        format.clone(),
                                        language.clone(),
                                        speed,
                                        user_id.clone(),
                                        user_role.clone(),
                                        provenance.clone(),
                                        cancel.clone(),
                                        &tts,
                                        &cleaning,
                                        &blobs,
                                        has_finish,
                                        idx,
                                    )
                                    .await
                                    {
                                        Ok(Some(audio)) => {
                                            if has_finish {
                                                emitted_final = true;
                                            }
                                            return Some((
                                                Ok(EnvelopeDelta::Audio(audio)),
                                                (upstream, buffers, max_chars, eof, emitted_final),
                                            ));
                                        }
                                        Ok(None) => continue,
                                        Err(e) => {
                                            return Some((
                                                Err(e),
                                                (upstream, buffers, max_chars, eof, emitted_final),
                                            ));
                                        }
                                    }
                                }
                                continue;
                            }
                            Some(Ok(other)) => {
                                return Some((
                                    Ok(other),
                                    (upstream, buffers, max_chars, eof, emitted_final),
                                ));
                            }
                            Some(Err(e)) => {
                                return Some((
                                    Err(e),
                                    (upstream, buffers, max_chars, eof, emitted_final),
                                ));
                            }
                            None => {
                                eof = true;
                                continue;
                            }
                        }
                    }
                }
            },
        );

        match text_stream {
            Some(text) => Ok(futures::stream::select(text, stream.boxed()).boxed()),
            None => Ok(stream.boxed()),
        }
    }
}

/// Helper - clean + synthesize + zwróć AudioStreamChunk z bytes.
#[allow(clippy::too_many_arguments)]
async fn synthesize_chunk(
    text: &str,
    model: &str,
    voice: Option<String>,
    format: Option<String>,
    language: Option<String>,
    speed: Option<f32>,
    user_id: Option<String>,
    user_role: Option<String>,
    // §2.5 - the streaming node's own stamp, cloned per chunk.
    provenance: crate::flow_engine::dispatcher::CallProvenance,
    cancel: tokio_util::sync::CancellationToken,
    tts: &Arc<dyn crate::flow_engine::dispatchers::TtsDispatcher>,
    cleaning: &Arc<dyn crate::flow_engine::dispatchers::TtsCleaningStore>,
    blobs: &Arc<dyn crate::flow_engine::blob_store::BlobStore>,
    is_final: bool,
    choice_index: u32,
) -> Result<Option<AudioStreamChunk>> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let cleaned = cleaning
        .clean(text, language.as_deref())
        .await
        .map_err(|e| anyhow!("tts streaming cleaning: {e}"))?;
    if cleaned.trim().is_empty() {
        debug!("tts streaming: skip empty cleaned chunk");
        return Ok(None);
    }
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let req = TtsRequest {
        model: model.to_string(),
        text: cleaned,
        voice,
        format: format.clone(),
        language,
        speed,
        user_id,
        user_role,
        cancel_token: cancel.clone(),
        provenance,
    };
    let response = tts
        .synthesize(req)
        .await
        .map_err(|e| anyhow!("tts streaming synthesize: {e}"))?;
    let bytes = blobs
        .get(&response.audio)
        .await
        .map_err(|e| anyhow!("tts streaming blob fetch: {e}"))?;
    Ok(Some(AudioStreamChunk {
        choice_index,
        bytes_delta: bytes,
        mime: response.mime,
        sample_rate: response.sample_rate,
        finish_reason: if is_final {
            Some(FinishReason::Stop)
        } else {
            None
        },
        text: Some(text.to_string()),
    }))
}

#[cfg(test)]
mod tests {
    use super::sentence_prefix_len;

    /// A dot the model's tokens put at the end of a delta inside a word
    /// ("Mamy-mamom." + "pl") was spoken as two halves in two audio chunks.
    #[test]
    fn a_sentence_ends_only_where_whitespace_follows_its_terminator() {
        assert_eq!(sentence_prefix_len("Strona Mamy-mamom."), 0);
        let text = "Strona Mamy-mamom.pl, ok. Dalej";
        assert_eq!(&text[..sentence_prefix_len(text)], "Strona Mamy-mamom.pl, ok.");
        assert_eq!(sentence_prefix_len("Lista:\n- jeden"), "Lista:\n".len());
    }
}
