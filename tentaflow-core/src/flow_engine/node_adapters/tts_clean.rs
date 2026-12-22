// =============================================================================
// Plik: flow_engine/node_adapters/tts_clean.rs
// Opis: TtsCleanNodeAdapter - czyści tekst przed TTS (emoji, skróty, fonetyka).
//       Plan v4.2 D3 - DbPool wycięty z adaptera, regex+cache+TTL siedzą w
//       impl `TtsCleaningStore`. Adapter widzi tylko clean(text) -> text.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};

use crate::flow_engine::envelope::{
    EnvelopeDelta, EnvelopeDeltaKind, FlowEnvelope, FlowValue, LlmStreamChunk, NodeInput,
};
use crate::flow_engine::node_adapter::{
    ExecutionContext, NodeAdapter, PortSpec, StreamingNodeAdapter,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub struct TtsCleanNodeAdapter;

impl TtsCleanNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for TtsCleanNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for TtsCleanNodeAdapter {
    fn node_type(&self) -> &str {
        "tts_clean"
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

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("tts_clean node requires exactly 1 input edge"))?;

        let mut out = (*input.envelope).clone();
        let text = match &out.payload {
            FlowValue::Text(t) => t.clone(),
            // Non-text payload - passthrough bez transformacji.
            _ => return Ok(out),
        };

        let cleaned = ctx.tts_cleaning.clean(&text, None).await?;
        out.payload = FlowValue::Text(cleaned);
        Ok(out)
    }
}

/// Streaming wariant - czyści każdą deltę tekstu (zazwyczaj całe zdanie, gdy
/// node siedzi za `sentence_buffer`) przez `ctx.tts_cleaning.clean()` zanim
/// trafi do TTS. Llm→Llm: nie zmienia kindu, tylko transformuje text_delta.
/// Cancel sprawdzany przed każdym blocking clean.
#[async_trait]
impl StreamingNodeAdapter for TtsCleanNodeAdapter {
    fn stream_input_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }
    fn stream_output_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }

    async fn process_stream(
        &self,
        _node: &FlowNode,
        upstream: BoxStream<'static, Result<EnvelopeDelta>>,
        _seed_envelope: std::sync::Arc<FlowEnvelope>,
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        let cancel = ctx.cancel_token.clone();
        let cleaning = ctx.tts_cleaning.clone();

        let stream = futures::stream::unfold(upstream, move |mut upstream| {
            let cancel = cancel.clone();
            let cleaning = cleaning.clone();
            async move {
                if cancel.is_cancelled() {
                    return None;
                }
                match upstream.next().await {
                    Some(Ok(EnvelopeDelta::Llm(chunk))) => {
                        let cleaned = if chunk.text_delta.is_empty() {
                            String::new()
                        } else {
                            match cleaning.clean(&chunk.text_delta, None).await {
                                Ok(c) => c,
                                Err(e) => {
                                    return Some((Err(anyhow!("tts_clean stream: {e}")), upstream))
                                }
                            }
                        };
                        Some((
                            Ok(EnvelopeDelta::Llm(LlmStreamChunk {
                                flush_speech: chunk.flush_speech,
                                choice_index: chunk.choice_index,
                                text_delta: cleaned,
                                finish_reason: chunk.finish_reason,
                                ..Default::default()
                            })),
                            upstream,
                        ))
                    }
                    Some(other) => Some((other, upstream)),
                    None => None,
                }
            }
        });

        Ok(stream.boxed())
    }
}
