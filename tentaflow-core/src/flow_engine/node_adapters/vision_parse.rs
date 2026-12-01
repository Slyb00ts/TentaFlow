// =============================================================================
// Plik: flow_engine/node_adapters/vision_parse.rs
// Opis: VisionParseNodeAdapter - parsowanie obrazu strony dokumentu na markdown
//       przez model VISION-CHAT (VLM na /v1/chat/completions, np. nemotron-parse).
//       Reużywa istniejącą ścieżkę vision-chat (ctx.llm.execute_chat z image part)
//       - zero duplikacji HTTP. Input: image(Image) → output: markdown(Text).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::blob_store::BlobRef;
use crate::flow_engine::dispatchers::LlmRequest;
use crate::flow_engine::envelope::{ChatMessage, FlowEnvelope, FlowValue, MessagePart, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "vision_parse";
/// Domyślny alias modelu vision-parse (failover aliasów rozwiązuje go do
/// realnego serwisu VLM). Operator pinuje go w `node.config['model']`.
const DEFAULT_MODEL: &str = "rag-parse";
/// Domyślny budżet tokenów - strona dokumentu jako markdown bywa długa.
const DEFAULT_MAX_TOKENS: u32 = 4096;

/// Instrukcje parsowania zależne od trybu `tools`. `markdown_bbox` i `markdown`
/// proszą o czysty markdown (struktura tabel GFM, kolejność czytania); `text`
/// o sam tekst bez znaczników. VLM i tak zwraca tekst - różnica to ile struktury
/// chcemy zachować. Bboxy są rolą detektorów (`page_detect`), nie tego nodu, więc
/// `markdown_bbox` różni się od `markdown` tylko naciskiem na zachowanie layoutu.
const INSTRUCTION_MARKDOWN: &str =
    "Wyodrębnij całą treść tej strony dokumentu jako czysty Markdown. \
     Zachowaj strukturę tabel (GFM), nagłówki, listy i kolejność czytania. \
     Zwróć WYŁĄCZNIE treść dokumentu, bez komentarza.";
const INSTRUCTION_TEXT: &str =
    "Wyodrębnij całą treść tekstową tej strony dokumentu w kolejności czytania. \
     Zwróć czysty tekst bez znaczników Markdown ani komentarza.";

pub struct VisionParseNodeAdapter;

/// One page-reading call, fully resolved.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PageReader {
    pub model: String,
    pub max_tokens: u32,
    pub instruction: String,
    pub temperature: f32,
}

impl VisionParseNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// How this block reads a page. Prompt, model, temperature and answer
    /// limit come from the agent the block names (`agent_id`); a setting on
    /// the block itself wins, and a block with no agent uses the built-in
    /// instruction for its `tools` mode on the `rag-parse` alias.
    pub(crate) fn reader(node: &FlowNode) -> Result<PageReader> {
        let agent = super::block_agent(node)?;
        Ok(Self::resolve_reader(node, agent.as_ref()))
    }

    pub(crate) fn resolve_reader(node: &FlowNode, agent: Option<&super::BlockAgent>) -> PageReader {
        let model = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or(agent.and_then(|a| a.model.as_deref()))
            .unwrap_or(DEFAULT_MODEL)
            .to_string();
        let max_tokens = node
            .config
            .get("max_tokens")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .or(agent.and_then(|a| a.max_tokens))
            .unwrap_or(DEFAULT_MAX_TOKENS);
        let built_in = match node
            .config
            .get("tools")
            .and_then(|v| v.as_str())
            .unwrap_or("markdown_bbox")
        {
            "text" => INSTRUCTION_TEXT,
            _ => INSTRUCTION_MARKDOWN,
        };
        PageReader {
            model,
            max_tokens,
            instruction: agent
                .and_then(|a| a.prompt.as_deref())
                .unwrap_or(built_in)
                .to_string(),
            // Reading a page is transcription: the default is deterministic.
            temperature: agent.and_then(|a| a.temperature).unwrap_or(0.0),
        }
    }

    fn resolve_image_source(envelope: &FlowEnvelope) -> Result<BlobRef> {
        match &envelope.payload {
            FlowValue::Image { blob_ref, .. } => Ok(blob_ref.clone()),
            other => Err(anyhow!(
                "vision_parse: payload musi być Image, dostał {}",
                other.kind()
            )),
        }
    }
}

/// Parsuje JEDEN obraz (blob) na markdown przez vision-chat. Wydzielone z
/// `execute`, żeby batch-owy `vision_parse_pages` reużywał DOKŁADNIE tę samą
/// ścieżkę (instrukcja + multimodal message + ctx.llm.execute_chat), bez
/// duplikacji budowania requestu ani kodowania obrazu. `envelope` służy tylko do
/// odczytu meta (flow_id/correlation_id) - payload obrazu przekazujemy osobno
/// w `blob_ref`, bo batch iteruje po wielu stronach jednego envelope.
pub(crate) async fn parse_image_to_markdown(
    ctx: &ExecutionContext,
    node: &FlowNode,
    envelope: &FlowEnvelope,
    blob_ref: BlobRef,
    reader: &PageReader,
) -> Result<(String, crate::flow_engine::envelope::TokenUsage)> {
    let messages = vec![ChatMessage::user_multimodal(vec![
        MessagePart::Text {
            text: reader.instruction.clone(),
        },
        MessagePart::Image {
            blob_ref,
            detail: "high".to_string(),
        },
    ])];

    let req = LlmRequest {
        // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
        provenance: ctx.provenance(),
        audio_out: None,
        reasoning_effort: None,
        model: reader.model.clone(),
        messages,
        temperature: Some(reader.temperature),
        max_tokens: Some(reader.max_tokens),
        top_p: None,
        frequency_penalty: None,
        presence_penalty: None,
        stop: Vec::new(),
        tools: Vec::new(),
        tool_choice: None,
        deadline: ctx.deadline,
        cancel_token: ctx.cancel_token.clone(),
        user_id: ctx.user_id.clone(),
        user_role: ctx.user_role.clone(),
        flow_id: envelope
            .meta
            .get("flow_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        flow_node_id: Some(node.id.clone()),
        agent_id: None,
        agent_run_id: None,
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
        .map_err(|e| anyhow!("vision_parse: dispatcher failed: {e}"))?;
    Ok((response.content, response.usage))
}

impl Default for VisionParseNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for VisionParseNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Image)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("markdown", FlowDataType::Text)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("vision_parse: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let blob_ref = Self::resolve_image_source(envelope)?;
        let reader = Self::reader(node)?;

        // Vision-chat: jeden obraz → markdown. Ścieżka (instrukcja + multimodal
        // message + ctx.llm.execute_chat) jest wspólna z batch-owym
        // `vision_parse_pages` przez `parse_image_to_markdown`. temperature=0
        // (deterministyczny parse) jest wewnątrz helpera.
        let (content, usage) = parse_image_to_markdown(
            ctx,
            node,
            envelope,
            blob_ref,
            &reader,
        )
        .await?;

        ctx.usage_sink.record(&node.id, usage);

        // Markdown = treść odpowiedzi. Payload staje się Text (kolejny node -
        // chunk / document_merge - czyta go bez znajomości obrazu).
        let mut out: FlowEnvelope = (**envelope).clone();
        out.payload = FlowValue::Text(content);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use serde_json::json;

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "vp1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn image_envelope() -> FlowEnvelope {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Image {
            blob_ref: BlobRef {
                id: "page1".into(),
                size_bytes: 100,
                mime: "image/png".into(),
                sha256: "deadbeef".into(),
            },
            mime: "image/png".into(),
            dims: None,
        };
        env
    }

    #[test]
    fn reader_without_an_agent_uses_the_built_in_instruction() {
        let plain = VisionParseNodeAdapter::resolve_reader(&node(json!({})), None);
        assert_eq!(plain.model, "rag-parse");
        assert_eq!(plain.max_tokens, DEFAULT_MAX_TOKENS);
        assert_eq!(plain.instruction, INSTRUCTION_MARKDOWN);
        assert_eq!(plain.temperature, 0.0);
        let text = VisionParseNodeAdapter::resolve_reader(&node(json!({"tools": "text"})), None);
        assert_eq!(text.instruction, INSTRUCTION_TEXT);
    }

    #[test]
    fn reader_takes_prompt_and_limits_from_the_agent_and_the_block_wins() {
        let agent = crate::flow_engine::node_adapters::BlockAgent {
            prompt: Some("Przepisz stronę.".into()),
            model: Some("agent-vlm".into()),
            temperature: Some(0.2),
            max_tokens: Some(8000),
            reasoning_effort: None,
            examples: Vec::new(),
        };
        let from_agent = VisionParseNodeAdapter::resolve_reader(&node(json!({})), Some(&agent));
        assert_eq!(from_agent.model, "agent-vlm");
        assert_eq!(from_agent.instruction, "Przepisz stronę.");
        assert_eq!(from_agent.max_tokens, 8000);
        let pinned = VisionParseNodeAdapter::resolve_reader(
            &node(json!({"model": "nemo", "max_tokens": 512})),
            Some(&agent),
        );
        assert_eq!(pinned.model, "nemo");
        assert_eq!(pinned.max_tokens, 512);
    }

    #[test]
    fn rejects_non_image_payload() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("nope".into());
        let err = VisionParseNodeAdapter::resolve_image_source(&env).unwrap_err();
        assert!(err.to_string().contains("musi być Image"));
    }

    #[tokio::test]
    async fn errors_when_no_input_edge() {
        let ctx = stub_ctx();
        let err = VisionParseNodeAdapter::new()
            .execute(&node(json!({})), &[], &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("brak krawędzi"));
    }
}
