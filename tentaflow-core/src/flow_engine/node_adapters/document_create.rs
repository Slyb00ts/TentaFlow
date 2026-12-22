// =============================================================================
// File: flow_engine/node_adapters/document_create.rs - flow block "Dokument"
// Purpose: turns a document (Markdown an LLM block wrote, or a JSON spec)
//          into a DOCX/PPTX/XLSX/PDF file with the organization's
//          template and brand kit - the same path as `core.document_create`.
//          The block's config names the purpose and format; the payload
//          carries only content. The file is recorded under the run's
//          conversation, so a chat flow shows it under its answer.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::documents::service;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::org::DEFAULT_ORG_ID;

pub const NODE_TYPE: &str = "document_create";

pub struct DocumentCreateNodeAdapter;

impl DocumentCreateNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DocumentCreateNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// What a payload holds: a JSON spec (a JSON value, or text that is one,
/// possibly in a ```json fence) or a document written as Markdown.
enum Payload {
    Spec(Value),
    Markdown(String),
}

fn payload_of(payload: &FlowValue) -> Result<Payload> {
    match payload {
        FlowValue::Json(Value::String(text)) => Ok(text_payload(text)?),
        FlowValue::Json(v) => Ok(Payload::Spec(v.clone())),
        FlowValue::Text(text) => text_payload(text),
        _ => Err(anyhow!(
            "the document block needs a JSON spec or a document written as Markdown"
        )),
    }
}

fn text_payload(text: &str) -> Result<Payload> {
    let trimmed = text.trim();
    let json = trimmed
        .strip_prefix("```json")
        .and_then(|rest| rest.trim_end().strip_suffix("```"))
        .map(str::trim)
        .or_else(|| trimmed.starts_with('{').then_some(trimmed));
    match json {
        Some(j) => serde_json::from_str(j)
            .map(Payload::Spec)
            .map_err(|err| anyhow!("the document spec is not valid JSON: {err}")),
        None if trimmed.is_empty() => Err(anyhow!("the document block got empty input")),
        None => Ok(Payload::Markdown(trimmed.to_string())),
    }
}

fn config_text<'a>(node: &'a FlowNode, key: &str) -> Option<&'a str> {
    node.config
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[async_trait]
impl NodeAdapter for DocumentCreateNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("out", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("document block '{}' has no input", node.id))?;
        let purpose = config_text(node, "purpose")
            .ok_or_else(|| anyhow!("document block '{}' has no purpose set", node.id))?;
        let format = config_text(node, "format").unwrap_or("docx");
        let payload = payload_of(&input.envelope.payload)?;
        let db = crate::db::global_pool().ok_or_else(|| anyhow!("core database unavailable"))?;
        let org_id = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ORG_ID.to_string());
        // Without a user only purposes open to everyone are usable: a
        // scheduled or system run must not reach a purpose limited to groups.
        let caller = service::Caller {
            org_id: &org_id,
            user_id: ctx.user_id.as_deref(),
            is_admin: false,
        };
        let session = input
            .envelope
            .meta
            .get(super::conversation_history::CONVERSATION_META_KEY)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| ctx.session_id.clone());
        let request = service::Request {
            purpose,
            format,
            file_name: config_text(node, "file_name"),
            content: match &payload {
                Payload::Spec(spec) => service::Content::Spec(spec),
                Payload::Markdown(text) => service::Content::Markdown {
                    text,
                    title: None,
                    subtitle: None,
                },
            },
            source: "flow",
            session_id: session.as_deref(),
        };
        let doc = service::generate(&db, &caller, &request)
            .await
            .map_err(|e| anyhow!("document block '{}': {e}", node.id))?;
        let mut out = (*input.envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({
            "document_id": doc.id,
            "file_name": doc.file_name,
            "format": doc.format.as_str(),
            "title": doc.title,
            "size_bytes": doc.size_bytes,
        }));
        Ok(out)
    }
}
