// =============================================================================
// Plik: flow_engine/node_adapters/memory.rs
// Opis: MemoryNodeAdapter - query/store w grafie wiedzy przez MemoryStore.
//       Tryb "query" (default): pobiera kontekst dla payload.Text i dopisuje
//       jako System message do envelope.context.system_prompts. Tryb "store":
//       zapisuje payload.Text do memory engine'u. Plan v4.2 D1: brak
//       cross-node lookupu - query/store budowane wyłącznie z inputs[0]
//       envelope + node config + ctx.session_id.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers::{MemoryQuery, MemoryRecord};
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "memory";
const DEFAULT_TOP_K: u32 = 10;
const MIN_RELEVANCE: f32 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Query,
    Store,
}

pub struct MemoryNodeAdapter;

impl MemoryNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_mode(node: &FlowNode) -> Mode {
        match node.config.get("mode").and_then(|v| v.as_str()) {
            Some("store") => Mode::Store,
            _ => Mode::Query,
        }
    }

    /// The memory engine partitions by one string and knows no owner, so the
    /// partition is made of the run's owner and the conversation's name: a
    /// session id picked by a caller must not open someone else's memory.
    fn pick_partition(node: &FlowNode, ctx: &ExecutionContext) -> Result<String> {
        let session = node
            .config
            .get("session_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or(ctx.session_id.as_deref())
            .ok_or_else(|| {
                anyhow!("memory adapter: no session_id (node config nor ctx.session_id)")
            })?;
        Ok(ctx.conversation_owner().partition(session))
    }

    fn payload_text(envelope: &FlowEnvelope) -> Result<String> {
        match &envelope.payload {
            FlowValue::Text(t) if !t.is_empty() => Ok(t.clone()),
            _ => Err(anyhow!(
                "memory adapter: payload must be non-empty Text, got {}",
                envelope.payload.kind()
            )),
        }
    }
}

impl Default for MemoryNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for MemoryNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        // Memory mutuje system_prompts; payload pass-through (Text wchodzi,
        // Text wychodzi).
        vec![PortSpec::new("full", FlowDataType::Text)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("memory adapter: missing input edge"))?;
        let envelope = &input.envelope;
        let mode = Self::pick_mode(node);
        let session = Self::pick_partition(node, ctx)?;
        // person_id: node config > envelope.meta > None. Speaker/STT
        // pipeline wstrzykuje rozpoznanego mówcę do meta['person_id'],
        // więc fallback z meta jest tym, co pozwala memory engine'owi
        // partycjonować recall/store po faktycznej osobie zamiast po
        // statycznej konfiguracji.
        let person_id = node
            .config
            .get("person_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                envelope
                    .meta
                    .get("person_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            });

        let query_text = Self::payload_text(envelope)?;

        match mode {
            Mode::Query => {
                let top_k = node
                    .config
                    .get("top_k")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32)
                    .unwrap_or(DEFAULT_TOP_K);
                let q = MemoryQuery {
                    session_id: Some(session),
                    person_id,
                    query_text,
                    top_k,
                };
                let recall = ctx.memory.recall(q).await?;

                // Wstrzykujemy do system_prompts agregowane facts (label
                // każdego hit'a powyżej MIN_RELEVANCE). Format: prosta
                // lista "- {label}". Adapter LLM zamieni system_prompts
                // na osobne System messages.
                let context_lines: Vec<String> = recall
                    .hits
                    .iter()
                    .filter(|h| h.score >= MIN_RELEVANCE)
                    .map(|h| format!("- {}", h.content))
                    .collect();

                let mut out: FlowEnvelope = (**envelope).clone();
                if !context_lines.is_empty() {
                    let prefix = node
                        .config
                        .get("context_prefix")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Kontekst z pamięci:");
                    let block = format!("{prefix}\n{}", context_lines.join("\n"));
                    out.context.system_prompts.push(block);
                }
                Ok(out)
            }
            Mode::Store => {
                let tags: Vec<String> = node
                    .config
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();

                let record = MemoryRecord {
                    session_id: Some(session),
                    person_id,
                    content: query_text,
                    tags,
                };
                let _receipt = ctx.memory.store(record).await?;
                // Store mode: passthrough envelope. Outcome może iść w meta
                // gdyby adapter chciał raportować - dziś tylko side effect.
                let out: FlowEnvelope = (**envelope).clone();
                Ok(out)
            }
        }
    }
}
