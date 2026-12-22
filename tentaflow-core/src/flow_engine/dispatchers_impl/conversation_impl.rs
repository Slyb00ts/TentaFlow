// =============================================================================
// Plik: flow_engine/dispatchers_impl/conversation_impl.rs
// Opis: ConversationHistoryImpl - durable conversation history backed by
//       SQLite (`conversation_messages`). This is the source of truth: it keeps
//       the full ChatMessage structure (tool_calls, tool_call_id, name,
//       multimodal parts) that the old in-memory text cache used to drop, and
//       survives restarts. DB work runs on a blocking pool thread because the
//       rusqlite connection behind `DbPool` uses blocking locks.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::db::{repository, DbPool};
use crate::flow_engine::dispatchers::conversation::{
    row_to_message, ConversationHistoryStore, EncodedMessage, StoredMessage,
};
use crate::flow_engine::envelope::ChatMessage;

pub struct ConversationHistoryImpl {
    db: DbPool,
}

impl ConversationHistoryImpl {
    pub fn new(db: DbPool) -> Self {
        Self { db }
    }
}

#[async_trait]
impl ConversationHistoryStore for ConversationHistoryImpl {
    async fn recent(&self, session_id: &str, limit: u32) -> Result<Vec<ChatMessage>> {
        let db = self.db.clone();
        let session = session_id.to_string();
        let rows = tokio::task::spawn_blocking(move || {
            repository::recent_conversation_messages(&db, &session, limit)
        })
        .await
        .map_err(|e| anyhow!("conversation recent join: {e}"))??;
        rows.iter().map(row_to_message).collect()
    }

    async fn count(&self, session_id: &str) -> Result<u64> {
        let db = self.db.clone();
        let session = session_id.to_string();
        tokio::task::spawn_blocking(move || repository::count_conversation_messages(&db, &session))
            .await
            .map_err(|e| anyhow!("conversation count join: {e}"))?
    }

    async fn conversation(&self, session_id: &str, newest: u32) -> Result<Vec<StoredMessage>> {
        let db = self.db.clone();
        let session = session_id.to_string();
        let rows = tokio::task::spawn_blocking(move || {
            repository::conversation_messages_with_first(&db, &session, newest)
        })
        .await
        .map_err(|e| anyhow!("conversation read join: {e}"))??;
        rows.iter()
            .map(|row| {
                // An unreadable citations column costs the message its
                // sources, never the conversation.
                let citations = row
                    .citations_json
                    .as_deref()
                    .filter(|raw| !raw.is_empty())
                    .and_then(|raw| serde_json::from_str(raw).ok());
                Ok(StoredMessage {
                    seq: row.seq,
                    message: row_to_message(row)?,
                    citations,
                })
            })
            .collect()
    }

    async fn append(&self, session_id: &str, message: ChatMessage) -> Result<()> {
        self.append_batch(session_id, std::slice::from_ref(&message))
            .await
    }

    async fn append_batch(&self, session_id: &str, messages: &[ChatMessage]) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let encoded = messages
            .iter()
            .map(EncodedMessage::from_message)
            .collect::<Result<Vec<_>>>()?;
        let db = self.db.clone();
        let session = session_id.to_string();
        tokio::task::spawn_blocking(move || {
            let rows: Vec<_> = encoded.iter().map(EncodedMessage::as_new_row).collect();
            repository::insert_conversation_messages(&db, &session, &rows)
        })
        .await
        .map_err(|e| anyhow!("conversation append join: {e}"))??;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn test_db() -> DbPool {
        // `db::init` runs migrations (including conversation_messages, v70).
        crate::db::init(Path::new(":memory:")).expect("init db")
    }

    #[tokio::test]
    async fn colliding_seq_is_ignored_not_duplicated() {
        // UNIQUE(session_id, seq) makes a retried write at an existing seq a
        // no-op - the idempotency guarantee `persist_turn` relies on.
        let store = ConversationHistoryImpl::new(test_db());
        store
            .append_batch("s", &[ChatMessage::user("a"), ChatMessage::assistant("b")])
            .await
            .unwrap();
        {
            let conn = store.db.write().unwrap();
            let affected = conn
                .execute(
                    "INSERT OR IGNORE INTO conversation_messages
                        (session_id, seq, role, content) VALUES ('s', 0, 'user', 'a')",
                    [],
                )
                .unwrap();
            assert_eq!(affected, 0, "colliding seq must be ignored");
        }
        let h = store.recent("s", 10).await.unwrap();
        assert_eq!(h.len(), 2);
    }
}
