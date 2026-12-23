// =============================================================================
// Plik: flow_engine/dispatchers/conversation.rs
// Opis: ConversationHistoryStore - durable conversation history contract.
//       SQLite is the source of truth; the in-memory cache is only a
//       read-through buffer. `recent` replays the last N messages for a
//       session in chronological order with full structure (tool_calls,
//       tool_call_id, name, multimodal parts). `append_batch` persists turns
//       durably. Mapping helpers between the DB row shape and ChatMessage
//       live here so both the store impl and the `persist_turn` node share one
//       lossless round-trip.
// =============================================================================

use std::borrow::Cow;

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::compliance::governance::attachments::Attachments;
use crate::compliance::governance::excerpts::{Excerpts, CLOSED};
use crate::flow_engine::node_adapter::ExecutionContext;

use crate::db::models::{DbConversationMessage, NewConversationMessage};
use crate::flow_engine::envelope::{ChatMessage, ChatMessageContent, ChatRole, MessagePart};

/// Every call takes the context of the run it is made for. A session id only
/// names a conversation of that run's owner (`ExecutionContext::conversation_owner`):
/// the same id used by another account or in another organization is another
/// conversation, and a stored message without a known owner is never returned.
#[async_trait]
pub trait ConversationHistoryStore: Send + Sync {
    /// Pobierz ostatnie `limit` wiadomości dla sesji. Pusta lista gdy brak.
    async fn recent(
        &self,
        session_id: &str,
        limit: u32,
        ctx: &ExecutionContext,
    ) -> Result<Vec<ChatMessage>>;

    /// Number of stored messages of the session.
    async fn count(&self, session_id: &str, ctx: &ExecutionContext) -> Result<u64>;

    /// The session's first message and its newest `newest` messages, oldest
    /// first, each with its position and the fragments it cites.
    async fn conversation(
        &self,
        session_id: &str,
        newest: u32,
        ctx: &ExecutionContext,
    ) -> Result<Vec<StoredMessage>>;

    /// Dopisz całą deltę tury jednym transakcyjnym batchem (durable,
    /// idempotentny na retry przez unikalne miejsce w rozmowie właściciela).
    async fn append_batch(
        &self,
        session_id: &str,
        messages: &[ChatMessage],
        ctx: &ExecutionContext,
    ) -> Result<()>;
}

/// One stored message of a conversation as a whole-conversation reader sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredMessage {
    /// Position in the session; a gap between two messages means the reader
    /// was handed the first message and the newest ones only.
    pub seq: i64,
    pub message: ChatMessage,
    /// The fragments a project-chat answer cites, each with its footnote
    /// number under `n`; `None` when the message cites nothing.
    pub citations: Option<serde_json::Value>,
}

/// Stable lowercase wire tag for a role - matches the table CHECK constraint.
pub fn role_to_str(r: ChatRole) -> &'static str {
    match r {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Tool => "tool",
    }
}

/// Parse a stored role tag. Unknown values fall back to User - legacy logs
/// could carry raw strings, and a malformed row must not abort a replay.
pub fn role_from_str(s: &str) -> ChatRole {
    match s.to_ascii_lowercase().as_str() {
        "system" => ChatRole::System,
        "assistant" => ChatRole::Assistant,
        "tool" => ChatRole::Tool,
        _ => ChatRole::User,
    }
}

/// Marks a message that a person sent with files. Its text is whole in `content`, and
/// `payload_ref` tells which parts of it are the files.
const WITH_FILES: &str = "chat_files";

/// Marks an answer, of a tool or of the model, made from sources the person had opened. Its text
/// is whole in `content`, and `payload_ref` tells which sources and which parts quote them.
pub(crate) const FROM_SOURCES: &str = "chat_sources";

/// Owned serialized columns for one outgoing row. Borrowed into a
/// `NewConversationMessage` at the insert call site (`as_new_row`) so the
/// repository keeps its `&str` insert shape while the serialized JSON lives long
/// enough for the batch transaction.
pub struct EncodedMessage {
    role: &'static str,
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<String>,
    tool_call_id: Option<String>,
    name: Option<String>,
    payload_ref: Option<String>,
    payload_kind: Option<&'static str>,
    node_id: Option<String>,
}

/// Stands in a stored message, on a line of its own, for a picture that was there for one answer
/// only. It is no sentence, because what is stored may be shown to a person as well.
const PICTURE_MARK: &str = "\u{FFFC}";

/// What a model reads in the place of the mark, so that it does not take itself for one that still
/// sees the picture.
const PICTURE_GONE: &str = "[A picture was attached to this message. It was not kept, so you cannot see it any more. When asked about it, say so and ask for the picture to be attached again.]";

/// A stored text as a model reads it again.
fn recalled(text: String) -> String {
    if !text.contains(PICTURE_MARK) {
        return text;
    }
    let line = |line| match line {
        PICTURE_MARK => PICTURE_GONE,
        line => line,
    };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

/// `content` without the pictures whose bytes end with the run.
fn lasting(content: &ChatMessageContent) -> Cow<'_, ChatMessageContent> {
    let temporary = |part: &MessagePart| matches!(part, MessagePart::Image { blob_ref, .. } if blob_ref.is_temporary());
    let ChatMessageContent::Parts(parts) = content else {
        return Cow::Borrowed(content);
    };
    if !parts.iter().any(temporary) {
        return Cow::Borrowed(content);
    }
    let kept: Vec<MessagePart> = parts
        .iter()
        .map(|part| match part {
            part if temporary(part) => MessagePart::Text {
                text: PICTURE_MARK.into(),
            },
            part => part.clone(),
        })
        .collect();
    let texts: Option<Vec<&str>> = kept
        .iter()
        .map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    Cow::Owned(match texts {
        Some(texts) => ChatMessageContent::Text(texts.join("\n\n")),
        None => ChatMessageContent::Parts(kept),
    })
}

impl EncodedMessage {
    /// Encode a `ChatMessage` for storage. Text content goes to `content`;
    /// multimodal Parts content is serialized to `content` (lossless round-trip)
    /// AND, when it carries an image, the first image's BlobRef id is mirrored
    /// into the queryable `payload_ref` column with `payload_kind = "image"`.
    /// The blob bytes already live in the BlobStore - this is only a pointer.
    /// `files` and `excerpts` are those known to the run that stores the message.
    pub(crate) fn from_message(
        msg: &ChatMessage,
        files: &Attachments,
        excerpts: &Excerpts,
    ) -> Result<Self> {
        let lasting = lasting(&msg.content);
        let (content, payload_ref, payload_kind) = match lasting.as_ref() {
            ChatMessageContent::Text(t) => {
                let (places, kind) = match msg.role {
                    ChatRole::User => (files.places(t), WITH_FILES),
                    ChatRole::Tool => (excerpts.places(t, false), FROM_SOURCES),
                    ChatRole::Assistant => (excerpts.places(t, true), FROM_SOURCES),
                    ChatRole::System => (None, WITH_FILES),
                };
                let places = places.transpose()?;
                let kind = places.is_some().then_some(kind);
                (Some(t.clone()), places, kind)
            }
            ChatMessageContent::Parts(parts) => {
                let raw = serde_json::to_string(lasting.as_ref())
                    .map_err(|e| anyhow!("serialize multimodal content: {e}"))?;
                let blob_id = parts.iter().find_map(|p| match p {
                    MessagePart::Image { blob_ref, .. } => Some(blob_ref.id.clone()),
                    MessagePart::Audio { blob_ref, .. } => Some(blob_ref.id.clone()),
                    MessagePart::Text { .. } => None,
                });
                match blob_id {
                    Some(id) => (Some(raw), Some(id), Some("image")),
                    None => (Some(raw), None, Some("parts")),
                }
            }
        };
        let tool_calls = match &msg.tool_calls {
            Some(calls) => Some(
                serde_json::to_string(calls).map_err(|e| anyhow!("serialize tool_calls: {e}"))?,
            ),
            None => None,
        };
        Ok(Self {
            role: role_to_str(msg.role),
            content,
            reasoning_content: msg.reasoning_content.clone(),
            tool_calls,
            tool_call_id: msg.tool_call_id.clone(),
            name: msg.name.clone(),
            payload_ref,
            payload_kind,
            node_id: None,
        })
    }

    pub fn as_new_row(&self) -> NewConversationMessage<'_> {
        NewConversationMessage {
            role: self.role,
            content: self.content.as_deref(),
            reasoning_content: self.reasoning_content.as_deref(),
            tool_calls: self.tool_calls.clone(),
            tool_call_id: self.tool_call_id.as_deref(),
            name: self.name.as_deref(),
            payload_ref: self.payload_ref.as_deref(),
            payload_kind: self.payload_kind,
            node_id: self.node_id.as_deref(),
            document_access: None,
        }
    }
}

/// Tells the run which parts of the messages it replays are files, so the model call that reads
/// them again is recorded with the same versions.
pub fn recall_files(rows: &[DbConversationMessage], files: &mut Attachments) -> Result<()> {
    let with_files = rows
        .iter()
        .filter(|row| row.payload_kind.as_deref() == Some(WITH_FILES));
    for row in with_files {
        let text = row.content.as_deref().unwrap_or_default();
        files
            .recall(text, row.payload_ref.as_deref().unwrap_or_default())
            .map_err(|e| anyhow!("files of a stored message (seq {}): {e}", row.seq))?;
    }
    Ok(())
}

/// Tells the run which of the messages it replays were made from sources, and which parts quote
/// them. One whose sources the person may no longer read gives way to a note that says so.
pub(crate) async fn recall_sources(rows: &mut [DbConversationMessage], ctx: &ExecutionContext) {
    let mut made: Vec<_> = rows
        .iter_mut()
        .filter(|row| row.payload_kind.as_deref() == Some(FROM_SOURCES))
        .collect();
    if made.is_empty() {
        return;
    }
    let stored = made
        .iter()
        .map(|row| {
            (
                row.content.clone().unwrap_or_default(),
                row.payload_ref.clone().unwrap_or_default(),
            )
        })
        .collect();
    let open = ctx.excerpts().recall(ctx, stored).await;
    for (row, open) in made.iter_mut().zip(open) {
        if open {
            ctx.protect_documents();
        } else {
            row.content = Some(CLOSED.to_owned());
            row.reasoning_content = None;
            row.citations_json = None;
        }
    }
}

/// Reconstruct a `ChatMessage` from a stored row with full structure. Multimodal
/// Parts content (`payload_kind = "parts"`) is deserialized from `content`;
/// `tool_calls` JSON is parsed back to the typed vec. A malformed JSON column is
/// an error so a corrupt row surfaces rather than silently dropping tool calls.
pub fn row_to_message(row: &DbConversationMessage) -> Result<ChatMessage> {
    let mut content = match (row.payload_kind.as_deref(), &row.content) {
        // "parts" (text-only multimodal) and "image" (parts with a blob) both
        // store the serialized ChatMessageContent::Parts in `content`.
        (Some("parts"), Some(raw)) | (Some("image"), Some(raw)) => serde_json::from_str(raw)
            .map_err(|e| anyhow!("deserialize multimodal content (seq {}): {e}", row.seq))?,
        (_, Some(text)) => ChatMessageContent::Text(text.clone()),
        (_, None) => ChatMessageContent::Text(String::new()),
    };
    match &mut content {
        ChatMessageContent::Text(text) => *text = recalled(std::mem::take(text)),
        ChatMessageContent::Parts(parts) => {
            for part in parts {
                if let MessagePart::Text { text } = part {
                    *text = recalled(std::mem::take(text));
                }
            }
        }
    }
    let tool_calls = match &row.tool_calls {
        Some(raw) => Some(
            serde_json::from_str(raw)
                .map_err(|e| anyhow!("deserialize tool_calls (seq {}): {e}", row.seq))?,
        ),
        None => None,
    };
    Ok(ChatMessage {
        role: role_from_str(&row.role),
        content,
        reasoning_content: row.reasoning_content.clone(),
        name: row.name.clone(),
        tool_call_id: row.tool_call_id.clone(),
        tool_calls,
    })
}
