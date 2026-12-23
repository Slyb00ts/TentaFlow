// =============================================================================
// Plik: flow_engine/node_adapters/persist_turn.rs
// Opis: PersistTurnNodeAdapter - durably writes the delta of the current
//       conversation turn (`context.messages[base..]`) to the conversation
//       history store. `base` is `meta["history_base_len"]` set by the
//       `conversation_history` read node (0 when absent), so only the live turn
//       (user input + assistant reply + tool results, multimodal included) is
//       persisted - never the replayed prefix. Idempotent: the store's
//       unique (owner, session, seq) makes a retried run a no-op. Sink-ish: the
//       envelope passes through unchanged so downstream nodes are unaffected.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{ChatMessageContent, FlowEnvelope, MessagePart, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::conversation_history::HISTORY_BASE_LEN_META;
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "persist_turn";

pub struct PersistTurnNodeAdapter;

impl PersistTurnNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_session(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
    ) -> Result<String> {
        super::conversation_history::conversation_of(node, envelope, ctx).ok_or_else(|| {
            anyhow!("persist_turn adapter: no session_id (node config nor ctx.session_id)")
        })
    }
}

impl Default for PersistTurnNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for PersistTurnNodeAdapter {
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
            .ok_or_else(|| anyhow!("persist_turn adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let session = Self::pick_session(node, envelope, ctx)?;
        let base = envelope
            .meta
            .get(HISTORY_BASE_LEN_META)
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        let messages = &envelope.context.messages;
        if base < messages.len() {
            let delta = &messages[base..];
            // Multimodal image blobs already live in the BlobStore (the vision
            // path put them there before they reached a message). Reading them
            // back via ctx.blobs and re-putting confirms the bytes are
            // retrievable from the durable store before we persist a row that
            // points at them - a dangling payload_ref would be worse than a
            // failed turn write. The serialized Parts content (written by the
            // store) keeps the full round-trip; payload_ref/payload_kind are the
            // queryable pointer columns.
            for msg in delta {
                if let ChatMessageContent::Parts(parts) = &msg.content {
                    for part in parts {
                        if let MessagePart::Image { blob_ref, .. } = part {
                            // Never durable: the store writes a note instead.
                            if blob_ref.is_temporary() {
                                continue;
                            }
                            ctx.blobs.get(blob_ref).await.map_err(|e| {
                                anyhow!("persist_turn: image blob {} unreadable: {e}", blob_ref.id)
                            })?;
                        }
                    }
                }
            }
            ctx.history.append_batch(&session, delta, ctx).await?;
        }

        // A run opened for this turn ends with it. Without this its row stayed
        // `running` until the next restart called it interrupted.
        let owned = envelope
            .meta
            .get(super::agent_context::TURN_OWNED_RUN_META)
            .and_then(|v| v.as_bool())
            == Some(true);
        if let (true, Some(run_id), Some(manager)) = (
            owned,
            envelope.meta.get("agent_run_id").and_then(|v| v.as_str()),
            crate::agents::agent_run_manager_global(),
        ) {
            let access = crate::project_studio::citations::DocumentAccess::for_turn(ctx)?;
            manager.close_turn_run(
                run_id,
                envelope.payload.as_text().unwrap_or_default(),
                access.as_deref(),
            );
        }

        Ok((**envelope).clone())
    }
}
