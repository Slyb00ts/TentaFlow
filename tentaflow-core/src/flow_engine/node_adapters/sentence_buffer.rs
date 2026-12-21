// =============================================================================
// Plik: flow_engine/node_adapters/sentence_buffer.rs
// Opis: SentenceBufferNodeAdapter - re-chunkuje streaming LLM tekst z granularności
//       per-token (raw z backendu) na granularność per-zdanie. Konsumuje
//       EnvelopeDelta::Llm, buforuje text_delta per choice, emituje pełne zdanie
//       jako jeden EnvelopeDelta::Llm gdy wykryje terminator (.!?…;\n) albo
//       przekroczy limit bufora. Pozwala wstawić blok między LLM a tts_clean/TTS
//       w Flow Builderze, żeby downstream dostawał całe zdania (lepsze cleaning +
//       TTS niż cięcie w połowie słowa).
//
//       Ten node jest na ścieżce tekst-do-mowy - reasoning_delta i tool_calls
//       NIE są forwardowane (spójne z tts_stream_bridge, który też bierze tylko
//       text_delta). Gałąź tekst-do-bąbla idzie LLM→output bezpośrednio, z
//       pominięciem tego bloku.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use std::collections::HashMap;

use crate::flow_engine::envelope::{
    EnvelopeDelta, EnvelopeDeltaKind, FinishReason, FlowEnvelope, LlmStreamChunk, NodeInput,
};
use crate::flow_engine::node_adapter::{
    ExecutionContext, NodeAdapter, PortSpec, StreamingNodeAdapter,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "sentence_buffer";

/// Sentence terminators - spójne z tts_stream_bridge / pii_filter.
const SENTENCE_TERMINATORS: &[char] = &['.', '!', '?', '…', ';', '\n'];

/// Maks znaków bufora przed forced flush, gdy zdanie nie ma terminatora
/// (np. długa lista bez kropek). Konfiguralnie przez `node.config['max_buffer_chars']`.
const DEFAULT_MAX_BUFFER_CHARS: usize = 1000;

pub struct SentenceBufferNodeAdapter;

impl SentenceBufferNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SentenceBufferNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for SentenceBufferNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("full", FlowDataType::Text),
            PortSpec::new("stream", FlowDataType::Text),
        ]
    }

    /// Blocking fallback - gdy node użyty poza stream chain'em. Pełny tekst jest
    /// już kompletny, więc buforowanie zdań to no-op; passthrough payloadu.
    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("sentence_buffer: missing input edge"))?;
        Ok((*input.envelope).clone())
    }
}

#[async_trait]
impl StreamingNodeAdapter for SentenceBufferNodeAdapter {
    fn stream_input_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }
    fn stream_output_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }

    async fn process_stream(
        &self,
        node: &FlowNode,
        upstream: BoxStream<'static, Result<EnvelopeDelta>>,
        _seed_envelope: std::sync::Arc<FlowEnvelope>,
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        let max_buffer_chars = node
            .config
            .get("max_buffer_chars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_BUFFER_CHARS);
        let cancel = ctx.cancel_token.clone();

        let stream = futures::stream::unfold(
            (
                upstream,
                HashMap::<u32, String>::new(),
                max_buffer_chars,
                false, // eof
                false, // emitted_final
            ),
            move |(mut upstream, mut buffers, max_chars, mut eof, mut emitted_final)| {
                let cancel = cancel.clone();
                async move {
                    loop {
                        if cancel.is_cancelled() {
                            return None;
                        }
                        if eof {
                            // Drain pozostałych buforów (po jednym choice na
                            // iterację), bez finish_reason - final marker idzie
                            // osobnym pustym chunkiem na końcu.
                            if let Some(idx) = buffers.keys().next().copied() {
                                let text = buffers.remove(&idx).unwrap();
                                if !text.is_empty() {
                                    return Some((
                                        Ok(EnvelopeDelta::Llm(LlmStreamChunk {
                                            choice_index: idx,
                                            text_delta: text,
                                            ..Default::default()
                                        })),
                                        (upstream, buffers, max_chars, eof, emitted_final),
                                    ));
                                }
                                continue;
                            }
                            if !emitted_final {
                                emitted_final = true;
                                return Some((
                                    Ok(EnvelopeDelta::Llm(LlmStreamChunk {
                                        choice_index: 0,
                                        text_delta: String::new(),
                                        finish_reason: Some(FinishReason::Stop),
                                        ..Default::default()
                                    })),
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
                                let has_terminator = chunk
                                    .text_delta
                                    .chars()
                                    .any(|c| SENTENCE_TERMINATORS.contains(&c));
                                let over_cap = buffer.len() >= max_chars;
                                let has_finish = chunk.finish_reason.is_some();
                                if has_terminator || over_cap || has_finish || chunk.flush_speech {
                                    let drained = std::mem::take(buffer);
                                    if drained.is_empty() && !has_finish {
                                        continue;
                                    }
                                    if has_finish {
                                        emitted_final = true;
                                    }
                                    return Some((
                                        Ok(EnvelopeDelta::Llm(LlmStreamChunk {
                                            choice_index: idx,
                                            text_delta: drained,
                                            flush_speech: chunk.flush_speech,
                                            finish_reason: chunk.finish_reason,
                                            ..Default::default()
                                        })),
                                        (upstream, buffers, max_chars, eof, emitted_final),
                                    ));
                                }
                                continue;
                            }
                            Some(Ok(other)) => {
                                // Nie-Llm delta - passthrough defensywny.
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

        Ok(stream.boxed())
    }
}
