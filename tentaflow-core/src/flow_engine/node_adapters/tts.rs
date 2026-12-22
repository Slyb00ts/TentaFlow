// =============================================================================
// Plik: flow_engine/node_adapters/tts.rs
// Opis: TtsNodeAdapter - JEDEN node TTS obsługujący oba tryby:
//   * blocking (NodeAdapter): cały tekst → audio za jednym razem.
//   * streaming: batch speech independently of the forwarded text stream.
//     VoxCPM2 needs continuous context across sentences to preserve timbre.
//     Both modes clean the text before synthesis.
// Tekst źródłowy trafia do artifacts['source_text'] (blocking) dla downstream.
// Gdy envelope.meta[META_OUTPUT_AUDIO] != "true" node jest przezroczysty:
// tekst/delty LLM płyną 1:1 bez cleaningu i bez rozwiązywania modelu TTS.
// =============================================================================

mod tempo;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::flow_engine::dispatchers::TtsRequest;
use crate::flow_engine::dispatchers_impl::dispatcher_failure;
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

/// Independent VoxCPM2 calls reset speaker context even with the same reference
/// and seed. Bound the wait for long replies while keeping short ones intact.
fn voxcpm_prefix_len(buffer: &str, limit: usize, finished: bool) -> usize {
    let Some((end, _)) = buffer.char_indices().nth(limit) else {
        return if finished { buffer.len() } else { 0 };
    };
    let prefix = &buffer[..end];
    let sentence = sentence_prefix_len(prefix);
    if sentence > 0 {
        return sentence;
    }
    prefix
        .rfind(char::is_whitespace)
        .filter(|&i| i > 0)
        .unwrap_or(end)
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

    fn pick_voice(node: &FlowNode, envelope: &FlowEnvelope, model: &str) -> Option<String> {
        if matches!(model, "voxcpm2" | "voxcpm2-q4-k") {
            if let Some(voice) = envelope.meta.get("assistant_voice").and_then(|v| v.as_str()) {
                return Some(voice.to_owned());
            }
        }
        Self::pick_optional_str(node, envelope, "voice")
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

        let model = Self::pick_model(node, envelope)?;
        let req = TtsRequest {
            voice: Self::pick_voice(node, envelope, &model),
            model,
            text: cleaned,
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
            .map_err(|e| dispatcher_failure("tts adapter: dispatcher failed", e))?;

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

/// Forward text independently so waiting for a complete VoxCPM2 utterance
/// never delays the transcript.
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
        let model = Self::pick_model(node, &seed_envelope)?;
        let continuous = matches!(model.as_str(), "voxcpm2" | "voxcpm2-q4-k");
        // Bound each pass below the 2,000-patch (~160 s) decoding budget
        // for typical Polish speech, leaving room for pauses.
        // Dense model names and numbers destabilize long VoxCPM2 generations.
        const VOXCPM_LIMIT: usize = 360;
        let max_buffer_chars = node
            .config
            .get("max_buffer_chars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(if continuous {
                VOXCPM_LIMIT
            } else {
                DEFAULT_MAX_BUFFER_CHARS
            });
        let forward_text = node
            .config
            .get("forward_text")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let voice = Self::pick_voice(node, &seed_envelope, &model);
        // VoxCPM2 accepts speed but emits identical PCM. Stretch only the
        // selected assistant, leaving voice previews and other models alone.
        let spoken = seed_envelope.meta.contains_key("assistant_voice");
        let slow_doris = continuous
            && seed_envelope.meta.get("assistant_voice").and_then(|v| v.as_str()) == Some("F5");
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
                            let _ = audio_tx.send(Err(e)).await;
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

        let stopped = cancel.clone().cancelled_owned();
        let stream = async_stream::try_stream! {
            let mut upstream = upstream;
            let mut buffers = HashMap::<u32, String>::new();
            let mut emitted_final = false;
            loop {
                let (idx, finished, flush) = match upstream.next().await.transpose()? {
                    Some(EnvelopeDelta::Llm(chunk)) => {
                        buffers.entry(chunk.choice_index).or_default().push_str(&chunk.text_delta);
                        (chunk.choice_index, chunk.finish_reason.is_some(), chunk.flush_speech)
                    }
                    Some(other) => {
                        yield other;
                        continue;
                    }
                    None => {
                        // Some producers end at EOF without a final delta.
                        let Some(idx) = buffers.keys().next().copied() else { break };
                        (idx, true, true)
                    }
                };
                let mut buffer = buffers.remove(&idx).unwrap_or_default();
                while !buffer.is_empty() {
                    let ready = if continuous {
                        voxcpm_prefix_len(&buffer, max_buffer_chars.clamp(1, VOXCPM_LIMIT), finished || flush)
                    } else if finished || flush || buffer.len() >= max_buffer_chars {
                        buffer.len()
                    } else {
                        sentence_prefix_len(&buffer)
                    };
                    if ready == 0 {
                        buffers.insert(idx, buffer);
                        break;
                    }
                    let rest = buffer.split_off(ready);
                    let text = std::mem::replace(&mut buffer, rest);
                    let speech = if spoken { super::llm::spoken::for_synthesis(&text) } else { text.clone() };
                    let cleaned = cleaning.clean(&speech, language.as_deref()).await
                        .map_err(|e| anyhow!("tts streaming cleaning: {e}"))?;
                    if cleaned.trim().is_empty() {
                        continue;
                    }
                    let req = TtsRequest {
                        model: model.clone(),
                        text: cleaned,
                        voice: voice.clone(),
                        format: format.clone(),
                        language: language.clone(),
                        speed,
                        user_id: user_id.clone(),
                        user_role: user_role.clone(),
                        cancel_token: cancel.clone(),
                        provenance: provenance.clone(),
                    };
                    if continuous {
                        let mut frames = tts.stream_synthesize(req).await?;
                        let mut transcript = Some(text);
                        let mut tempo = slow_doris.then(tempo::SpeechTempo::default);
                        while let Some(frame) = frames.next().await {
                            let mut audio = frame?;
                            if let Some(processor) = &mut tempo {
                                if audio.bytes_delta.len() % 2 != 0 || audio.sample_rate != Some(48_000) {
                                    Err(anyhow!("Expected 48 kHz PCM16 from VoxCPM2"))?;
                                }
                                audio.bytes_delta = processor.process(&audio.bytes_delta, audio.finish_reason.is_some());
                            }
                            if audio.bytes_delta.is_empty() {
                                continue;
                            }
                            audio.choice_index = idx;
                            audio.text = transcript.take();
                            audio.finish_reason = None;
                            yield EnvelopeDelta::Audio(audio);
                        }
                    } else {
                        let response = tts.synthesize(req).await?;
                        let bytes = blobs.get(&response.audio).await?;
                        let last = finished && buffer.is_empty();
                        emitted_final |= last;
                        yield EnvelopeDelta::Audio(AudioStreamChunk {
                            choice_index: idx,
                            bytes_delta: bytes,
                            mime: response.mime,
                            sample_rate: response.sample_rate,
                            finish_reason: last.then_some(FinishReason::Stop),
                            text: Some(text),
                        });
                    }
                }
            }
            if !emitted_final {
                yield EnvelopeDelta::Audio(AudioStreamChunk {
                    choice_index: 0,
                    bytes_delta: Vec::new(),
                    mime: if continuous { "audio/pcm".into() } else { format.unwrap_or_else(|| "audio/wav".into()) },
                    sample_rate: continuous.then_some(48_000),
                    finish_reason: Some(FinishReason::Stop),
                    text: None,
                });
            }
        };
        let audio: BoxStream<'static, Result<EnvelopeDelta>> = stream.boxed();
        let output = match text_stream {
            Some(text) => futures::stream::select(text, audio).boxed(),
            None => audio,
        };
        Ok(output.take_until(stopped).boxed())
    }
}

#[cfg(test)]
mod tests {
    use super::{sentence_prefix_len, voxcpm_prefix_len};

    #[test]
    fn voxcpm_keeps_sentences_together_and_splits_long_replies_losslessly() {
        let reply = "Cześć.\nJak się masz? Jeszcze jedno zdanie.";
        assert_eq!(voxcpm_prefix_len(reply, 64, false), 0);
        assert_eq!(voxcpm_prefix_len(reply, 64, true), reply.len());
        let split = voxcpm_prefix_len(reply, 24, true);
        assert_eq!(&reply[..split], "Cześć.\nJak się masz?");
        assert_eq!(
            voxcpm_prefix_len(&reply[split..], 24, true),
            reply.len() - split
        );
    }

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
