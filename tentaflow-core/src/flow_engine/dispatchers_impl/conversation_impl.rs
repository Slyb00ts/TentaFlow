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
use crate::flow_engine::node_adapter::ExecutionContext;
use crate::project_studio::citations::{DocumentAccess, Documents};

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
    async fn recent(
        &self,
        session_id: &str,
        limit: u32,
        ctx: Option<&ExecutionContext>,
    ) -> Result<Vec<ChatMessage>> {
        let db = self.db.clone();
        let session = session_id.to_string();
        let mut rows = tokio::task::spawn_blocking(move || {
            repository::recent_conversation_messages(&db, &session, limit)
        })
        .await
        .map_err(|e| anyhow!("conversation recent join: {e}"))??;
        Documents::replay(ctx, session_id, &mut rows).await;
        rows.iter().map(row_to_message).collect()
    }

    async fn count(&self, session_id: &str) -> Result<u64> {
        let db = self.db.clone();
        let session = session_id.to_string();
        tokio::task::spawn_blocking(move || repository::count_conversation_messages(&db, &session))
            .await
            .map_err(|e| anyhow!("conversation count join: {e}"))?
    }

    async fn conversation(
        &self,
        session_id: &str,
        newest: u32,
        ctx: Option<&ExecutionContext>,
    ) -> Result<Vec<StoredMessage>> {
        let db = self.db.clone();
        let session = session_id.to_string();
        let mut rows = tokio::task::spawn_blocking(move || {
            repository::conversation_messages_with_first(&db, &session, newest)
        })
        .await
        .map_err(|e| anyhow!("conversation read join: {e}"))??;
        Documents::replay(ctx, session_id, &mut rows).await;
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
        self.append_batch(session_id, std::slice::from_ref(&message), None)
            .await
    }

    async fn append_batch(
        &self,
        session_id: &str,
        messages: &[ChatMessage],
        ctx: Option<&ExecutionContext>,
    ) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let access = ctx.map(DocumentAccess::for_context).transpose()?.flatten();
        // Keep only the caller's own input outside the document gate. Flows
        // can also render retrieved passages into a synthetic user message.
        let question = ctx
            .filter(|ctx| access.is_some() && !ctx.settle.protected_prompt)
            .and_then(|ctx| {
                messages.iter().position(|message| {
                    message.role == crate::flow_engine::envelope::ChatRole::User
                        && (ctx.initial_envelope.context.messages.contains(message)
                            || message.text().is_some_and(|text| {
                                ctx.initial_envelope.payload.as_text() == Some(text)
                            }))
                })
            });
        let encoded = messages
            .iter()
            .map(EncodedMessage::from_message)
            .collect::<Result<Vec<_>>>()?;
        let db = self.db.clone();
        let session = session_id.to_string();
        tokio::task::spawn_blocking(move || {
            let rows: Vec<_> = encoded
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    let mut row = message.as_new_row();
                    if Some(index) != question {
                        row.document_access = access.as_deref();
                    }
                    row
                })
                .collect();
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
    async fn private_project_messages_require_the_bound_session_and_all_source_grants() {
        let store = ConversationHistoryImpl::new(test_db());
        let scope = |owner: &str, session: &str| {
            let scope = crate::services::knowledge::KnowledgeScope::for_test(
                "project",
                "org",
                Path::new("."),
                crate::services::knowledge::KnowledgeAccess::Read,
                None,
            );
            scope
                .documents()
                .bind("org", owner, "project", session)
                .unwrap();
            let mut ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
            ctx.user_id = Some(owner.into());
            ctx.org_id = Some("org".into());
            ctx.knowledge = Some(std::sync::Arc::new(scope));
            ctx
        };
        let owner = scope("owner", "mine");
        let other = scope("other", "theirs");

        for (text, refs) in [
            ("project answer", "[]"),
            (
                "answer without a visible citation",
                r#"[["addon:journal/entries","withdrawn"]]"#,
            ),
            ("damaged grant", "not-json"),
        ] {
            repository::append_project_chat_message(
                &store.db,
                "mine",
                "assistant",
                text,
                None,
                refs,
            )
            .unwrap();
        }

        for reader in [None, Some(&other)] {
            assert!(store.recent("mine", 3, reader).await.unwrap().is_empty());
            assert!(store
                .conversation("mine", 3, reader)
                .await
                .unwrap()
                .is_empty());
        }
        let visible = store.recent("mine", 3, Some(&owner)).await.unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].text(), Some("project answer"));
        let visible = store.conversation("mine", 3, Some(&owner)).await.unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].message.text(), Some("project answer"));
    }

    #[tokio::test]
    async fn revoked_history_preserves_the_original_question_and_ordinary_turns_only() {
        let store = ConversationHistoryImpl::new(test_db());
        let mut ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        ctx.user_id = Some("owner".into());
        ctx.org_id = Some("org".into());
        let messages = [
            ChatMessage::user("what about this note?"),
            ChatMessage::user("synthetic message with the retrieved passage"),
            ChatMessage::assistant("protected summary"),
        ];
        std::sync::Arc::make_mut(&mut ctx.initial_envelope)
            .context
            .messages
            .push(messages[0].clone());
        store
            .append_batch(
                "thread",
                &[ChatMessage::assistant("earlier turn")],
                Some(&ctx),
            )
            .await
            .unwrap();
        let documents = Documents::default();
        documents.record("addon:journal/entries", "withdrawn");
        ctx.settle.retain_documents(&documents);
        store
            .append_batch("thread", &messages, Some(&ctx))
            .await
            .unwrap();

        let rows = repository::recent_conversation_messages(&store.db, "thread", 10).unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows[2].document_access.is_some() && rows[3].document_access.is_some());
        for reader in [None, Some(&ctx)] {
            let visible = store.recent("thread", 10, reader).await.unwrap();
            assert_eq!(visible.len(), 2);
            assert_eq!(visible[0].text(), Some("earlier turn"));
            assert_eq!(visible[1], messages[0]);
        }

        // A model alias can resolve to another flow. Its prompt was
        // generated from the private passage, even in the user role.
        ctx.mark_shared_input();
        let provenance = ctx.provenance();
        let mut runtime = crate::services::runtime::context::ExecutionContext::new(
            None,
            provenance.origin,
            provenance.actor.clone(),
        );
        runtime.private_documents = provenance.private_documents;
        let mut nested = crate::flow_engine::dispatcher::FlowRequestMeta::new(
            "child",
            provenance.origin,
            provenance.actor,
        );
        runtime.bind_flow(&mut nested);
        assert_eq!(nested.org_id, ctx.org_id);
        ctx.settle = nested.settle;
        assert!(ctx.has_shared_input());
        store
            .append_batch("nested", &messages, Some(&ctx))
            .await
            .unwrap();
        assert!(store
            .recent("nested", 10, Some(&ctx))
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn colliding_seq_is_ignored_not_duplicated() {
        // UNIQUE(session_id, seq) makes a retried write at an existing seq a
        // no-op - the idempotency guarantee `persist_turn` relies on.
        let store = ConversationHistoryImpl::new(test_db());
        store
            .append_batch(
                "s",
                &[ChatMessage::user("a"), ChatMessage::assistant("b")],
                None,
            )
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
        let h = store.recent("s", 10, None).await.unwrap();
        assert_eq!(h.len(), 2);
    }
}
