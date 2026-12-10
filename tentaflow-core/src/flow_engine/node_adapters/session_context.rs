// =============================================================================
// Plik: flow_engine/node_adapters/session_context.rs
// Opis: SessionContextNodeAdapter - klasyfikuje stan sesji (first / continue
//       / unclear) i dopisuje odpowiedni system prompt z PromptStore do
//       envelope.context.system_prompts. Heurystyka first-message: pusta
//       envelope.context.messages (plan v4.2 D1, bez cross-node lookup).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "session_context";

pub struct SessionContextNodeAdapter;

impl SessionContextNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_prompt_id<'a>(node: &'a FlowNode, key: &str) -> Option<&'a str> {
        node.config
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    }

    /// Heurystyka noise: payload Text < 3 znaki / same cyfry / sama
    /// interpunkcja. Empty payload też traktujemy jako noise (nie ma
    /// nic do sklasyfikowania). Reszta wariantów (Audio/Image/Json)
    /// → false (multimodal nie jest noise'em z natury).
    fn is_noise(envelope: &FlowEnvelope) -> bool {
        match &envelope.payload {
            FlowValue::Text(t) => {
                let trimmed = t.trim();
                if trimmed.len() < 3 {
                    return true;
                }
                if trimmed
                    .chars()
                    .all(|c| c.is_ascii_digit() || c.is_whitespace())
                {
                    return true;
                }
                if trimmed
                    .chars()
                    .all(|c| c.is_ascii_punctuation() || c.is_whitespace())
                {
                    return true;
                }
                false
            }
            FlowValue::Empty => true,
            _ => false,
        }
    }
}

impl Default for SessionContextNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for SessionContextNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Any)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("session_context adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let is_first = envelope.context.messages.is_empty();
        let is_noise = Self::is_noise(envelope);

        let prompt_id = if is_noise && !is_first {
            Self::pick_prompt_id(node, "unclear_prompt_id")
        } else if is_first {
            Self::pick_prompt_id(node, "first_prompt_id")
        } else {
            Self::pick_prompt_id(node, "continue_prompt_id")
        };

        let mut out: FlowEnvelope = (**envelope).clone();
        if let Some(pid) = prompt_id {
            if let Some(content) = ctx.prompts.get_prompt(pid, None).await? {
                if !content.is_empty() {
                    out.context.system_prompts.push(content);
                }
            }
        }
        Ok(out)
    }
}
