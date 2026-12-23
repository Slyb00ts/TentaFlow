// =============================================================================
// Plik: flow_engine/node_adapters/vision_llm.rs
// Opis: VisionNodeAdapter - multimodal LLM (text + image → text). Etap 3b.
//       Single-image scope (multi-image batch zostaje na cardinality stage).
//       Image source = inputs[0].envelope.payload (FlowValue::Image). Prompt
//       z node.config['prompt'] albo ostatniej user message w envelope.context.
//       Backend dispatched przez istniejący LlmDispatcher z multimodal Parts.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::blob_store::BlobRef;
use crate::flow_engine::dispatchers::LlmRequest;
use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{
    ChatMessage, ChatMessageContent, ChatRole, FlowEnvelope, FlowValue, MessagePart, NodeInput,
};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::library_prompt;
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "vision_llm";

pub struct VisionNodeAdapter;

impl VisionNodeAdapter {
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
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        Err(anyhow!(
            "vision adapter: no model - node config 'model' nor envelope.meta['model']"
        ))
    }

    fn pick_optional_f32(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<f32> {
        node.config
            .get(key)
            .and_then(|v| v.as_f64())
            .or_else(|| envelope.meta.get(key).and_then(|v| v.as_f64()))
            .map(|f| f as f32)
    }

    fn pick_optional_u32(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<u32> {
        node.config
            .get(key)
            .and_then(|v| v.as_u64())
            .or_else(|| envelope.meta.get(key).and_then(|v| v.as_u64()))
            .map(|u| u as u32)
    }

    fn pick_stop(node: &FlowNode) -> Vec<String> {
        node.config
            .get("stop")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn resolve_image_source(envelope: &FlowEnvelope) -> Result<BlobRef> {
        match &envelope.payload {
            FlowValue::Image { blob_ref, .. } => Ok(blob_ref.clone()),
            other => Err(anyhow!(
                "vision adapter: payload must be Image, got {}",
                other.kind()
            )),
        }
    }

    fn resolve_prompt(node: &FlowNode, envelope: &FlowEnvelope) -> Result<String> {
        if let Some(p) = node
            .config
            .get("prompt")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(p.to_string());
        }
        // Ostatnia user message text content. Skip multimodal Parts (vision
        // request seed wsadzi tekst pytania osobno via text part, ale text-only
        // historia też pasuje).
        if let Some(text) = envelope
            .context
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, ChatRole::User))
            .and_then(|m| match &m.content {
                ChatMessageContent::Text(t) if !t.is_empty() => Some(t.clone()),
                ChatMessageContent::Parts(parts) => parts.iter().find_map(|p| match p {
                    MessagePart::Text { text } if !text.is_empty() => Some(text.clone()),
                    _ => None,
                }),
                _ => None,
            })
        {
            return Ok(text);
        }
        Err(anyhow!(
            "vision adapter: no prompt (node.config['prompt'] empty, brak user message text w envelope.context)"
        ))
    }

    fn pick_detail(node: &FlowNode) -> String {
        node.config
            .get("detail")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("auto")
            .to_string()
    }
}

impl Default for VisionNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for VisionNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Image)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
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
            .ok_or_else(|| anyhow!("vision adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let blob_ref = Self::resolve_image_source(envelope)?;
        let library = library_prompt::filled(node, envelope, ctx).await?;
        let (instruction, prompt) = match (library, Self::resolve_prompt(node, envelope)) {
            (Some(text), Ok(question)) => (Some(text), question),
            // Nobody asked anything about the picture: the instruction is the question.
            (Some(text), Err(_)) => (None, text),
            (None, question) => (None, question?),
        };
        let detail = Self::pick_detail(node);
        let model = Self::pick_model(node, envelope)?;

        // Compose messages: system_prompts → JEDNA System (ścisłe szablony
        // czatu dopuszczają dokładnie jedną i przerywają na drugiej - patrz
        // `llm.rs::build_messages`); istniejące context.messages PRZED
        // (history); na końcu user multimodal z prompt + image.
        let sections: Vec<&str> = envelope
            .context
            .system_prompts
            .iter()
            .map(String::as_str)
            .chain(instruction.as_deref())
            .filter(|s| !s.trim().is_empty())
            .collect();
        let mut messages: Vec<ChatMessage> = Vec::new();
        if !sections.is_empty() {
            messages.push(ChatMessage::system(sections.join("\n\n")));
        }
        messages.extend(envelope.context.messages.iter().cloned());
        messages.push(ChatMessage::user_multimodal(vec![
            MessagePart::Text { text: prompt },
            MessagePart::Image { blob_ref, detail },
        ]));

        let req = LlmRequest {
            // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
            provenance: ctx.provenance(),
            audio_out: None,
            reasoning_effort: None,
            model,
            messages,
            temperature: Self::pick_optional_f32(node, envelope, "temperature"),
            max_tokens: Self::pick_optional_u32(node, envelope, "max_tokens"),
            top_p: Self::pick_optional_f32(node, envelope, "top_p"),
            frequency_penalty: Self::pick_optional_f32(node, envelope, "frequency_penalty"),
            presence_penalty: Self::pick_optional_f32(node, envelope, "presence_penalty"),
            stop: Self::pick_stop(node),
            tools: Vec::new(),
            tool_choice: None,
            deadline: ctx.deadline,
            cancel_token: ctx.cancel_token.clone(),
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            // Per-call audit correlation (§3.4) - flow_node_id from the node id,
            // the rest from envelope meta when the harness set it.
            flow_id: envelope
                .meta
                .get("flow_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            flow_node_id: Some(node.id.clone()),
            agent_id: envelope
                .meta
                .get("agent_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            agent_run_id: envelope
                .meta
                .get("agent_run_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            correlation_id: envelope
                .meta
                .get("correlation_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
        };

        let response = ctx
            .llm
            .execute_chat(req)
            .await
            .map_err(|e| dispatcher_failure("vision adapter: dispatcher failed", e))?;

        ctx.usage_sink.record(&node.id, response.usage);

        let mut out: FlowEnvelope = (**envelope).clone();
        out.payload = FlowValue::Text(response.content.clone());
        let mut assistant = ChatMessage::assistant(response.content);
        assistant.reasoning_content = response.reasoning_content;
        out.context.messages.push(assistant);
        Ok(out)
    }
}
