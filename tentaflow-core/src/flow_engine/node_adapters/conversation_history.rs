// =============================================================================
// Plik: flow_engine/node_adapters/conversation_history.rs
// Opis: ConversationHistoryNodeAdapter - pobiera ostatnie N wiadomości z
//       ConversationHistoryStore i wstrzykuje je do envelope.context.messages
//       (przed dotychczasowymi). This node is read-only: it records
//       `history_base_len` in meta (count of replayed rows) so a downstream
//       `persist_turn` node can compute the turn delta and write the WHOLE turn
//       (user input, assistant reply, tool results, multimodal) durably. The
//       old "append the user text here" side effect is gone - it only ever
//       captured a Text payload and dropped the assistant reply and tool
//       results, so durable persistence now lives entirely in `persist_turn`.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::compliance::governance::attachments::Attachments;
use crate::flow_engine::envelope::{
    ChatMessage, ChatMessageContent, ChatRole, FlowEnvelope, NodeInput,
};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "conversation_history";
const DEFAULT_MAX_MESSAGES: u32 = 20;

/// Characters a message is counted by when a window budget applies. Parts
/// (images, audio) carry no text worth budgeting here.
fn message_chars(m: &ChatMessage) -> usize {
    match &m.content {
        ChatMessageContent::Text(t) => t.chars().count(),
        ChatMessageContent::Parts(_) => 0,
    }
}

/// How many of the `total` stored messages to replay under a cap of `max`.
/// The window's first message moves in steps of half the cap instead of with
/// every new message: a model server reuses a prompt only up to the first token
/// that differs, and a window sliding by one turn changed the prompt right after
/// the system prompt, so every turn of a long conversation was computed from
/// scratch. The window holds between `max - step + 1` and `max` messages.
fn stable_window(total: u64, max: u32) -> u32 {
    let max = u64::from(max.max(1));
    if total <= max {
        return max as u32;
    }
    let step = (max / 2).max(1);
    let start = (total - max).div_ceil(step) * step;
    (total - start) as u32
}

/// Fits the replayed window into a character budget: a single message above
/// `per_message` keeps only its head, then the OLDEST messages are dropped until
/// the sum fits `total`. The count cap alone lets a few long answers (a runaway
/// 70k-character reply is enough) push the next prompt past the model's context.
/// `files` stand in some of the messages, and one that is cut stays known.
fn fit_history(
    history: &mut Vec<ChatMessage>,
    per_message: Option<usize>,
    total: Option<usize>,
    files: &mut Attachments,
) {
    if let Some(cap) = per_message {
        for m in history.iter_mut() {
            if let ChatMessageContent::Text(t) = &mut m.content {
                if t.chars().count() > cap {
                    *t = format!("{} [...]", files.head(t, cap));
                }
            }
        }
    }
    if let Some(total) = total {
        let mut sum: usize = history.iter().map(message_chars).sum();
        let mut drop = 0;
        while sum > total && drop < history.len() {
            sum -= message_chars(&history[drop]);
            drop += 1;
        }
        history.drain(..drop);
    }
}

/// Meta key carrying the number of messages replayed from the durable store.
/// `persist_turn` reads it as the delta boundary: only `messages[base..]` is a
/// new turn that must be written. Engine plumbing - not user-facing.
pub const HISTORY_BASE_LEN_META: &str = "history_base_len";

pub struct ConversationHistoryNodeAdapter;

/// `envelope.meta` key naming the conversation a run continues, when it is not
/// the run's own session. A background agent run is its own session (the run
/// id), so a caller whose turns belong to one longer conversation - a Code
/// Studio session - names it here, and history and persistence both follow it.
pub const CONVERSATION_META_KEY: &str = "conversation_id";

/// The conversation this node reads or writes: the node's own config, then the
/// conversation the caller named, then the run's session.
pub(crate) fn conversation_of(
    node: &FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Option<String> {
    let named = |value: Option<&serde_json::Value>| {
        value
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    named(node.config.get("session_id"))
        .or_else(|| named(envelope.meta.get(CONVERSATION_META_KEY)))
        .or_else(|| ctx.session_id.clone())
}

impl ConversationHistoryNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Resolves the conversation to replay. `Ok(None)` means "this run has no
    /// conversation": a node with `require_session: false` sits in a shell
    /// shared between a conversational caller and a one-shot one (the RAG
    /// `query` shell answers both the project chat and the addon's `ask`), and
    /// a one-shot run has nothing to replay. Without the opt-in a missing
    /// session stays a hard error, so a chat flow that forgot to pass one still
    /// fails loudly instead of silently losing its memory.
    fn pick_session(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
    ) -> Result<Option<String>> {
        if let Some(s) = conversation_of(node, envelope, ctx) {
            return Ok(Some(s));
        }
        let required = node
            .config
            .get("require_session")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if required {
            return Err(anyhow!(
                "conversation_history adapter: no session_id (node config nor ctx.session_id)"
            ));
        }
        Ok(None)
    }
}

impl Default for ConversationHistoryNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for ConversationHistoryNodeAdapter {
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
            .ok_or_else(|| anyhow!("conversation_history adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let session = Self::pick_session(node, envelope, ctx)?;
        let max = node
            .config
            .get("max_messages")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
            .unwrap_or(DEFAULT_MAX_MESSAGES);

        let mut history = match session {
            Some(ref s) => {
                let total = ctx.history.count(s, ctx).await?;
                ctx.history
                    .recent(s, stable_window(total, max), ctx)
                    .await?
            }
            None => Vec::new(),
        };
        // A chat stores the user's message before the run starts, so the window
        // ends with it. A flow that renders that message into its payload (the
        // RAG answer reads fragments first and the question last) opts out of
        // the stored copy with `turn_in_payload`: the model then gets ONE user
        // turn for it instead of the bare message followed by the payload. The
        // earlier turns stay byte-identical, so the prompt prefix a model server
        // caches is unchanged.
        if super::setting_bool(node, "turn_in_payload", false) {
            let own = ctx
                .initial_envelope
                .payload
                .as_text()
                .map(str::trim)
                .filter(|t| !t.is_empty());
            if own.is_some_and(|own| {
                history.last().is_some_and(|m| {
                    m.role == ChatRole::User && m.text().map(str::trim) == Some(own)
                })
            }) {
                history.pop();
            }
        }
        // The window is cut by count, so it can open on tool results whose
        // assistant call fell outside it. A result with no call before it is
        // refused by strict backends ("tool message must follow tool_calls").
        let config_chars = |key: &str| {
            node.config
                .get(key)
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
        };
        // With `window_share` the history is a share of what the model it
        // feeds can read, so a larger window keeps more of the conversation;
        // a limit the flow sets still caps it. The budget depends on the
        // model only, never on the turn, so the replayed prefix stays the
        // same from turn to turn and the model server can reuse it.
        let (per_message, total) = match super::shared_window_chars(node, ctx).await? {
            Some(share) => {
                let total = config_chars("max_chars").map_or(share, |limit| limit.min(share));
                (
                    config_chars("max_message_chars").or(Some(total / 3)),
                    Some(total),
                )
            }
            None => (config_chars("max_message_chars"), config_chars("max_chars")),
        };
        fit_history(
            &mut history,
            per_message,
            total,
            &mut ctx.settle.lineage.lock().files,
        );
        let orphaned = history
            .iter()
            .take_while(|m| m.role == ChatRole::Tool)
            .count();
        history.drain(..orphaned);
        let base_len = history.len();

        let mut out: FlowEnvelope = (**envelope).clone();
        // Plan v4.2 D1: cross-node lookup zabity, więc wstrzykujemy historię
        // PRZED istniejącymi messages - zachowujemy chronologię (najstarsza
        // pierwsza). Inline system prompts z envelope.context.system_prompts
        // dochodzą później w llm adapter.
        let mut new_msgs = history;
        new_msgs.extend(out.context.messages.drain(..));
        out.context.messages = new_msgs;

        // Delta boundary for `persist_turn`: everything from `base_len` onward
        // is the live turn (user input + assistant reply + tool results) that
        // must be written durably; the prefix is already-persisted history.
        out.meta.insert(
            HISTORY_BASE_LEN_META.to_string(),
            serde_json::Value::from(base_len),
        );
        Ok(out)
    }
}
