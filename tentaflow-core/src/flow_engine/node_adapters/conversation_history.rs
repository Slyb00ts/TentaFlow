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
fn fit_history(history: &mut Vec<ChatMessage>, per_message: Option<usize>, total: Option<usize>) {
    if let Some(cap) = per_message {
        for m in history.iter_mut() {
            if let ChatMessageContent::Text(t) = &mut m.content {
                if t.chars().count() > cap {
                    let head: String = t.chars().take(cap).collect();
                    *t = format!("{head} [...]");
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
                let total = ctx.history.count(s).await?;
                ctx.history.recent(s, stable_window(total, max)).await?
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
        fit_history(&mut history, per_message, total);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::ConversationHistoryStore;
    use crate::flow_engine::envelope::{ChatMessage, FlowValue};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "h1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(env: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "trigger".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    /// Read-only fake: this node must NOT write, so any append is a test
    /// failure (durable persistence moved to `persist_turn`).
    struct FakeHistory {
        messages: Vec<ChatMessage>,
        appended: Mutex<usize>,
    }

    #[async_trait]
    impl ConversationHistoryStore for FakeHistory {
        async fn recent(&self, _: &str, n: u32) -> Result<Vec<ChatMessage>> {
            let skip = self.messages.len().saturating_sub(n as usize);
            Ok(self.messages[skip..].to_vec())
        }
        async fn count(&self, _: &str) -> Result<u64> {
            Ok(self.messages.len() as u64)
        }
        async fn conversation(
            &self,
            _: &str,
            _: u32,
        ) -> Result<Vec<crate::flow_engine::dispatchers::StoredMessage>> {
            panic!("conversation_history replays a window, never the whole conversation");
        }
        async fn append(&self, _: &str, _: ChatMessage) -> Result<()> {
            *self.appended.lock().unwrap() += 1;
            Ok(())
        }
        async fn append_batch(&self, _: &str, m: &[ChatMessage]) -> Result<()> {
            *self.appended.lock().unwrap() += m.len();
            Ok(())
        }
    }

    /// A Code Studio turn continues the session's conversation, not the run's.
    #[tokio::test]
    async fn a_named_conversation_wins_over_the_run_session() {
        let node = node(json!({}));
        let mut envelope = FlowEnvelope::empty();
        let mut ctx = stub_ctx();
        ctx.session_id = Some("run-1".into());
        assert_eq!(
            conversation_of(&node, &envelope, &ctx).as_deref(),
            Some("run-1")
        );
        envelope.meta.insert(
            CONVERSATION_META_KEY.into(),
            serde_json::Value::String("code-session:s1".into()),
        );
        assert_eq!(
            conversation_of(&node, &envelope, &ctx).as_deref(),
            Some("code-session:s1")
        );
    }

    #[tokio::test]
    async fn injects_recent_history_before_existing_and_sets_base_len() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("now".into());
        env.context.messages = vec![ChatMessage::user("now")];
        let mut ctx = stub_ctx();
        ctx.session_id = Some("s1".into());
        let fake = Arc::new(FakeHistory {
            messages: vec![
                ChatMessage::user("old1"),
                ChatMessage::assistant("old1-reply"),
            ],
            appended: Mutex::new(0),
        });
        ctx.history = fake.clone();

        let out = ConversationHistoryNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();

        assert_eq!(out.context.messages.len(), 3);
        assert_eq!(out.context.messages[0].text(), Some("old1"));
        assert_eq!(out.context.messages[1].text(), Some("old1-reply"));
        assert_eq!(out.context.messages[2].text(), Some("now"));
        // base_len = 2 replayed rows; the live turn is messages[2..].
        assert_eq!(
            out.meta.get(HISTORY_BASE_LEN_META),
            Some(&serde_json::Value::from(2usize))
        );
        // Read node never writes.
        assert_eq!(*fake.appended.lock().unwrap(), 0);
    }

    /// A flow that renders the user's message into its payload (the RAG
    /// answer: fragments, then the question) replays the conversation without
    /// the copy of that message the chat stored before the run, so the model
    /// gets one user turn for it; the earlier turns are replayed unchanged.
    #[tokio::test]
    async fn a_turn_rendered_into_the_payload_is_not_replayed_twice() {
        use crate::flow_engine::node_adapters::llm::LlmNodeAdapter;
        async fn replay(config: serde_json::Value, stored_last: &str) -> FlowEnvelope {
            let mut ctx = stub_ctx();
            ctx.session_id = Some("s".into());
            let mut initial = FlowEnvelope::empty();
            initial.payload = FlowValue::Text("Jaka jest stawka?".into());
            ctx.initial_envelope = Arc::new(initial);
            ctx.history = Arc::new(FakeHistory {
                messages: vec![
                    ChatMessage::user("Co to za ustawa?"),
                    ChatMessage::assistant("Ustawa o podatku [1]."),
                    ChatMessage::user(stored_last),
                ],
                appended: Mutex::new(0),
            });
            let mut env = FlowEnvelope::empty();
            env.payload = FlowValue::Text(
                "Kontekst (zakumulowane pasaże):\n=== Fragment [F1] - plik: a.pdf ===\n12%\n\n\
                 Pytanie: Jaka jest stawka?\n"
                    .into(),
            );
            ConversationHistoryNodeAdapter::new()
                .execute(&node(config), &[input(env)], &ctx)
                .await
                .unwrap()
        }
        let user_turns = |out: &FlowEnvelope| -> Vec<String> {
            let mut messages = out.context.messages.clone();
            messages.extend(LlmNodeAdapter::payload_user_message(
                out,
                &out.context.messages,
            ));
            messages
                .iter()
                .filter(|m| m.role == ChatRole::User)
                .map(|m| m.text().unwrap_or_default().to_string())
                .collect()
        };

        let out = replay(json!({"turn_in_payload": true}), " Jaka jest stawka? ").await;
        let texts: Vec<_> = out
            .context
            .messages
            .iter()
            .map(|m| m.text().unwrap())
            .collect();
        assert_eq!(texts, ["Co to za ustawa?", "Ustawa o podatku [1]."]);
        assert_eq!(out.meta[HISTORY_BASE_LEN_META], serde_json::json!(2));
        let users = user_turns(&out);
        assert_eq!(users.len(), 2);
        assert!(users[1].ends_with("Pytanie: Jaka jest stawka?\n"));

        // A last message that is not this run's own stays history.
        let out = replay(json!({"turn_in_payload": true}), "Inne pytanie").await;
        assert_eq!(out.context.messages.len(), 3);

        // Without the opt-in the stored message is replayed as before.
        let out = replay(json!({}), "Jaka jest stawka?").await;
        assert_eq!(out.context.messages.len(), 3);
        assert_eq!(user_turns(&out).len(), 3);
    }

    #[tokio::test]
    async fn empty_history_yields_base_len_zero_and_no_write() {
        let env = FlowEnvelope::empty();
        let mut ctx = stub_ctx();
        ctx.session_id = Some("s2".into());
        let fake = Arc::new(FakeHistory {
            messages: Vec::new(),
            appended: Mutex::new(0),
        });
        ctx.history = fake.clone();

        let out = ConversationHistoryNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(HISTORY_BASE_LEN_META),
            Some(&serde_json::Value::from(0usize))
        );
        assert_eq!(*fake.appended.lock().unwrap(), 0);
    }

    /// A run without a conversation is an error by default - a chat flow that
    /// forgot its session must fail loudly, not silently lose its memory.
    #[tokio::test]
    async fn missing_session_is_an_error_by_default() {
        let env = FlowEnvelope::empty();
        let mut ctx = stub_ctx();
        ctx.session_id = None;
        let err = ConversationHistoryNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no session_id"));
    }

    /// The shared RAG shell opts out: the addon's one-shot `ask` has nothing to
    /// replay, so the node passes through with an empty history.
    #[tokio::test]
    async fn missing_session_replays_nothing_when_not_required() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("question".into());
        let mut ctx = stub_ctx();
        ctx.session_id = None;
        let fake = Arc::new(FakeHistory {
            messages: vec![ChatMessage::user("other-session")],
            appended: Mutex::new(0),
        });
        ctx.history = fake.clone();

        let out = ConversationHistoryNodeAdapter::new()
            .execute(
                &node(json!({"require_session": false})),
                &[input(env)],
                &ctx,
            )
            .await
            .expect("shared shell answers a caller without a conversation");
        assert!(out.context.messages.is_empty(), "nothing to replay");
        assert_eq!(
            out.meta.get(HISTORY_BASE_LEN_META),
            Some(&serde_json::Value::from(0usize))
        );
        assert_eq!(out.payload.as_text(), Some("question"));
    }

    /// With `window_share` the replayed history grows with the window of the
    /// model it feeds; a window the flow sets wins over the reported one.
    #[tokio::test]
    async fn a_shared_window_scales_the_replayed_history() {
        use crate::flow_engine::node_adapter::test_support::WindowLlm;
        async fn replayed(window: Option<u32>, config: serde_json::Value) -> usize {
            let mut ctx = stub_ctx();
            ctx.session_id = Some("s".into());
            ctx.llm = WindowLlm::new(window, "");
            ctx.history = Arc::new(FakeHistory {
                messages: (0..20)
                    .map(|i| ChatMessage::assistant(format!("{i} {}", "x".repeat(5000))))
                    .collect(),
                appended: Mutex::new(0),
            });
            let out = ConversationHistoryNodeAdapter::new()
                .execute(&node(config), &[input(FlowEnvelope::empty())], &ctx)
                .await
                .unwrap();
            out.context.messages.iter().map(message_chars).sum()
        }
        let share = json!({"window_share": 0.25});
        let small = replayed(Some(8192), share.clone()).await;
        let large = replayed(Some(131_072), share.clone()).await;
        assert!(small > 0 && small < 5000, "{small}");
        assert!(large > 10 * small, "{small} vs {large}");
        let set_large = json!({"window_share": 0.25, "context_tokens": 131_072});
        assert_eq!(replayed(Some(8192), set_large).await, large);
        let set_small = json!({"window_share": 0.25, "context_tokens": 8192});
        assert_eq!(replayed(Some(131_072), set_small).await, small);
        // A limit the flow sets still caps the scaled history.
        let capped = json!({"window_share": 0.25, "max_chars": 9000});
        assert!(replayed(Some(131_072), capped).await <= 9000);
    }

    #[test]
    fn the_window_start_moves_in_half_cap_steps() {
        // Up to the cap everything is replayed.
        assert_eq!(stable_window(7, 20), 20);
        assert_eq!(stable_window(20, 20), 20);
        // Past it the first replayed message is 10, then 20, ... and stays put
        // while the conversation grows by up to ten messages.
        let start = |total: u64| total - u64::from(stable_window(total, 20));
        assert_eq!(start(21), 10);
        assert_eq!(start(30), 10);
        assert_eq!(start(31), 20);
        assert_eq!(start(40), 20);
        for total in 21..200u64 {
            let n = u64::from(stable_window(total, 20));
            assert!((11..=20).contains(&n), "{total} -> {n}");
        }
        assert_eq!(stable_window(5, 1), 1);
    }

    #[tokio::test]
    async fn replays_the_stable_window_of_a_long_conversation() {
        let env = FlowEnvelope::empty();
        let mut ctx = stub_ctx();
        ctx.session_id = Some("s3".into());
        let fake = Arc::new(FakeHistory {
            messages: (0..25)
                .map(|i| ChatMessage::user(format!("m{i}")))
                .collect(),
            appended: Mutex::new(0),
        });
        ctx.history = fake.clone();

        let out = ConversationHistoryNodeAdapter::new()
            .execute(&node(json!({"max_messages": 20})), &[input(env)], &ctx)
            .await
            .unwrap();
        assert_eq!(out.context.messages.len(), 15);
        assert_eq!(out.context.messages[0].text(), Some("m10"));
    }

    #[test]
    fn history_window_fits_a_character_budget() {
        let msg = |role, text: &str| ChatMessage {
            role,
            content: ChatMessageContent::Text(text.to_string()),
            reasoning_content: None,
            name: None,
            tool_call_id: None,
            tool_calls: None,
        };
        let mut h = vec![
            msg(ChatRole::User, "old question"),
            msg(ChatRole::Assistant, &"x".repeat(5000)),
            msg(ChatRole::User, "new question"),
        ];
        fit_history(&mut h, Some(100), Some(120));
        // The long reply is cut to its head, then the oldest message is dropped.
        assert_eq!(h.len(), 2);
        assert!(
            matches!(&h[0].content, ChatMessageContent::Text(t) if t.ends_with("[...]") && t.len() < 120)
        );
        assert!(matches!(&h[1].content, ChatMessageContent::Text(t) if t == "new question"));
    }
}
