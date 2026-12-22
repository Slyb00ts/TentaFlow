// =============================================================================
// Plik: flow_engine/dispatchers_impl/conversation_impl.rs
// Opis: ConversationHistoryImpl - durable conversation history backed by
//       SQLite (`conversation_messages`). This is the source of truth: it keeps
//       the full ChatMessage structure (tool_calls, tool_call_id, name,
//       multimodal parts) that the old in-memory text cache used to drop, and
//       survives restarts. DB work runs on a blocking pool thread because the
//       rusqlite connection behind `DbPool` uses blocking locks.
// =============================================================================

use std::collections::btree_map::{BTreeMap, Entry};

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::db::models::ConversationOwner;
use crate::db::{repository, DbPool};
use crate::flow_engine::dispatchers::conversation::{
    recall_files, recall_sources, row_to_message, ConversationHistoryStore, EncodedMessage,
    StoredMessage,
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

/// Set once every register that names owners was read and compared.
const OWNERS_SETTLED: &str = "conversation_owners_settled";

/// Gives the conversations stored before v247 to the owners this node's own
/// registers name: agent runs, project chats and Code Studio sessions. Their
/// session ids were minted by Core for one person. An id a client chose has no
/// register, so nobody can be shown to own that conversation and it stays
/// unread.
///
/// Every register is read before the first write, because the one that cannot
/// be read may be the one that names somebody else. A failure leaves the marker
/// unset and the next start tries again.
pub(crate) fn settle_known_owners(db: &DbPool) -> Result<()> {
    if repository::get_setting(db, OWNERS_SETTLED)?.is_some() {
        return Ok(());
    }
    let registers = [
        repository::run_conversation_owners(db)?,
        crate::project_studio::repository::chat_owners()?,
        crate::code_studio::repository::conversation_owners(db)?,
    ];
    let (settled, disputed) = settle_owners(db, registers.into_iter().flatten())?;
    repository::set_setting(db, OWNERS_SETTLED, "1")?;
    if settled + disputed > 0 {
        tracing::info!(
            settled,
            disputed,
            "owners of the stored conversations compared"
        );
    }
    Ok(())
}

/// Stores the owner of every conversation its register entries agree on.
/// Returns how many conversations got one and how many are disputed: those keep
/// their messages without an owner.
pub(crate) fn settle_owners(
    db: &DbPool,
    named: impl IntoIterator<Item = (String, ConversationOwner)>,
) -> Result<(usize, usize)> {
    let mut agreed: BTreeMap<String, Option<ConversationOwner>> = BTreeMap::new();
    for (session_id, owner) in named {
        match agreed.entry(session_id) {
            Entry::Vacant(entry) => {
                entry.insert(Some(owner));
            }
            Entry::Occupied(mut entry) => {
                if entry.get().as_ref() != Some(&owner) {
                    entry.insert(None);
                }
            }
        }
    }
    let (mut settled, mut disputed) = (0, 0);
    for (session_id, owner) in agreed {
        match owner {
            Some(owner) => {
                settled += repository::settle_conversation_owner(db, &owner, &session_id)? as usize;
            }
            None => disputed += 1,
        }
    }
    Ok((settled, disputed))
}

#[async_trait]
impl ConversationHistoryStore for ConversationHistoryImpl {
    async fn recent(
        &self,
        session_id: &str,
        limit: u32,
        ctx: &ExecutionContext,
    ) -> Result<Vec<ChatMessage>> {
        let db = self.db.clone();
        let owner = ctx.conversation_owner();
        let session = session_id.to_string();
        let turn = ctx.chat_turn(session_id);
        let mut rows = tokio::task::spawn_blocking(move || {
            repository::recent_conversation_messages(&db, &owner, &session, limit, turn.as_ref())
        })
        .await
        .map_err(|e| anyhow!("conversation recent join: {e}"))??;
        Documents::replay(ctx, session_id, &mut rows).await;
        recall_files(&rows, &mut ctx.settle.lineage.lock().files)?;
        recall_sources(&mut rows, ctx).await;
        rows.iter().map(row_to_message).collect()
    }

    async fn count(&self, session_id: &str, ctx: &ExecutionContext) -> Result<u64> {
        let db = self.db.clone();
        let owner = ctx.conversation_owner();
        let session = session_id.to_string();
        let turn = ctx.chat_turn(session_id);
        tokio::task::spawn_blocking(move || {
            repository::count_conversation_messages(&db, &owner, &session, turn.as_ref())
        })
        .await
        .map_err(|e| anyhow!("conversation count join: {e}"))?
    }

    async fn conversation(
        &self,
        session_id: &str,
        newest: u32,
        ctx: &ExecutionContext,
    ) -> Result<Vec<StoredMessage>> {
        let db = self.db.clone();
        let owner = ctx.conversation_owner();
        let session = session_id.to_string();
        let turn = ctx.chat_turn(session_id);
        let mut rows = tokio::task::spawn_blocking(move || {
            repository::conversation_messages_with_first(
                &db,
                &owner,
                &session,
                newest,
                turn.as_ref(),
            )
        })
        .await
        .map_err(|e| anyhow!("conversation read join: {e}"))??;
        Documents::replay(ctx, session_id, &mut rows).await;
        recall_files(&rows, &mut ctx.settle.lineage.lock().files)?;
        recall_sources(&mut rows, ctx).await;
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

    async fn append_batch(
        &self,
        session_id: &str,
        messages: &[ChatMessage],
        ctx: &ExecutionContext,
    ) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let turn = ctx.chat_turn(session_id);
        let access = DocumentAccess::for_context(ctx)?;
        // An answer of the chat replaces the one it repeats and is shown again
        // later, so the rights it was made under have to hold until it is stored.
        if let Some(turn) = turn.as_ref().filter(|_| access.is_some()) {
            if !DocumentAccess::holds(ctx).await {
                repository::withhold_conversation_turn(&self.db, turn)?;
                return Err(anyhow!("a document of the answer is no longer readable"));
            }
        }
        // Keep only the caller's own input outside the document gate. Flows
        // can also render retrieved passages into a synthetic user message.
        let question = (access.is_some() && !ctx.settle.protected_prompt)
            .then(|| {
                messages.iter().position(|message| {
                    message.role == crate::flow_engine::envelope::ChatRole::User
                        && (ctx.initial_envelope.context.messages.contains(message)
                            || message.text().is_some_and(|text| {
                                ctx.initial_envelope.payload.as_text() == Some(text)
                            }))
                })
            })
            .flatten();
        let files = ctx.settle.lineage.lock().files.clone();
        let excerpts = ctx.excerpts();
        let encoded = messages
            .iter()
            .map(|message| EncodedMessage::from_message(message, &files, &excerpts))
            .collect::<Result<Vec<_>>>()?;
        let db = self.db.clone();
        let owner = ctx.conversation_owner();
        let session = session_id.to_string();
        let stopped = ctx.cancel_token.clone();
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
            repository::insert_conversation_messages(
                &db,
                &owner,
                &session,
                &rows,
                turn.as_ref(),
                &stopped,
            )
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

    fn participant(org: &str, user: &str) -> ExecutionContext {
        let mut ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        ctx.org_id = Some(org.into());
        ctx.user_id = Some(user.into());
        ctx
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
                &ConversationOwner::user("org", "owner"),
                "mine",
                "assistant",
                text,
                None,
                refs,
            )
            .unwrap();
        }

        // The owner's own run outside the project is no proof either: the grants
        // of the cited documents are checked against the bound chat.
        let mut unbound = scope("owner", "another chat");
        unbound.knowledge = None;
        for reader in [&unbound, &other] {
            assert!(store.recent("mine", 3, reader).await.unwrap().is_empty());
            assert!(store
                .conversation("mine", 3, reader)
                .await
                .unwrap()
                .is_empty());
        }
        let visible = store.recent("mine", 3, &owner).await.unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].text(), Some("project answer"));
        let visible = store.conversation("mine", 3, &owner).await.unwrap();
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
            .append_batch("thread", &[ChatMessage::assistant("earlier turn")], &ctx)
            .await
            .unwrap();
        let documents = Documents::default();
        documents.record("addon:journal/entries", "withdrawn");
        ctx.settle.retain_documents(&documents);
        store.append_batch("thread", &messages, &ctx).await.unwrap();

        let rows = repository::recent_conversation_messages(
            &store.db,
            &ctx.conversation_owner(),
            "thread",
            10,
            None,
        )
        .unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows[2].document_access.is_some() && rows[3].document_access.is_some());
        let visible = store.recent("thread", 10, &ctx).await.unwrap();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].text(), Some("earlier turn"));
        assert_eq!(visible[1], messages[0]);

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
        store.append_batch("nested", &messages, &ctx).await.unwrap();
        assert!(store.recent("nested", 10, &ctx).await.unwrap().is_empty());
    }

    /// A document withdrawn while the answer was being made used to be noticed only by the next
    /// reader, after the answer had replaced the one that stood.
    #[tokio::test]
    async fn an_answer_whose_document_was_withdrawn_replaces_nothing() {
        use crate::db::repository::TurnRecord;
        use crate::flow_engine::chat_turn::{RunningTurn, Wording};

        let store = ConversationHistoryImpl::new(test_db());
        let owner = ConversationOwner::user("org", "withdrawn");
        let id = |turn: u128| uuid::Uuid::from_u128(turn).to_string();
        let ask = |turn, text: &str, repeat_of: Option<u128>| {
            let repeat_of = repeat_of.map(id);
            let reader = tokio_util::sync::CancellationToken::new();
            let mut running = RunningTurn::claim(
                owner.clone(),
                "chat",
                &id(turn),
                repeat_of.as_deref(),
                &reader,
            )
            .unwrap();
            running
                .ask(&store.db, Some(&Wording::new(text, &[])))
                .unwrap();
            let ctx = participant("org", "withdrawn");
            ctx.settle.lineage.lock().turn = Some(running.turn().clone());
            ctx
        };
        let said = |text: &str| [ChatMessage::user("q"), ChatMessage::assistant(text)];

        let first = ask(1, "q", None);
        store
            .append_batch("chat", &said("kept"), &first)
            .await
            .unwrap();
        let repeat = ask(2, "q", Some(1));
        let other = ask(3, "another", None);
        for reader in [&repeat, &other] {
            let documents = Documents::default();
            documents.record("addon:journal/entries", "withdrawn");
            reader.settle.retain_documents(&documents);
            let refused = store.append_batch("chat", &said("private"), reader).await;
            assert!(refused.is_err());
        }
        let records = repository::conversation_turn_records(
            &store.db,
            &owner,
            "chat",
            &[id(2), id(3)],
            false,
            true,
        )
        .unwrap();
        assert!(matches!(&records[0], Some(TurnRecord::Answered(kept)) if kept.turn_id == id(1)));
        assert!(matches!(&records[1], Some(TurnRecord::Withheld)));

        // A run that the first execution started keeps a conversation of its own, which the
        // repeat of the question does not touch.
        store
            .append_batch("child", &said("found"), &first)
            .await
            .unwrap();
        assert_eq!(store.count("child", &first).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn the_files_of_a_question_come_back_with_it_to_its_author_only() {
        use crate::compliance::governance::attachments::Attachments;
        let store = ConversationHistoryImpl::new(test_db());
        let file = tentaflow_protocol::ChatAttachment {
            name: "umowa.md".into(),
            content: "Najemca płaci do 10 dnia miesiąca.".into(),
        };
        let (asked, files) = Attachments::compose("do kiedy?", &[file]).unwrap();
        let author = participant("org", "anna");
        author.settle.lineage.lock().files = files.clone();
        let typed = "--- umowa.md ---\nwpisane ręcznie\n--- EOF ---";
        let turn = [
            ChatMessage::user(asked.clone()),
            ChatMessage::assistant("Do 10 dnia."),
            ChatMessage::user(typed),
        ];
        store.append_batch("chat", &turn, &author).await.unwrap();

        for whole in [false, true] {
            // A later question is another run, which knows no file until it reads the history.
            let later = participant("org", "anna");
            let texts: Vec<_> = if whole {
                let read = store.conversation("chat", 5, &later).await.unwrap();
                read.into_iter().map(|stored| stored.message).collect()
            } else {
                store.recent("chat", 5, &later).await.unwrap()
            };
            assert_eq!(texts, turn);
            assert_eq!(later.settle.lineage.lock().files, files);
        }
        let stranger = participant("org", "bartek");
        assert!(store.recent("chat", 5, &stranger).await.unwrap().is_empty());
        assert!(stranger.settle.lineage.lock().files.is_empty());

        // Without knowing which data a message holds, a run may not pass it on.
        let changed = "UPDATE conversation_messages SET content='inna treść' WHERE seq=0";
        store.db.write().unwrap().execute(changed, []).unwrap();
        assert!(store.recent("chat", 5, &author).await.is_err());
    }

    #[tokio::test]
    async fn colliding_seq_is_ignored_not_duplicated() {
        // The unique (owner, session, seq) makes a retried write at an existing
        // seq a no-op - the idempotency guarantee `persist_turn` relies on.
        let store = ConversationHistoryImpl::new(test_db());
        let ctx = participant("org", "owner");
        store
            .append_batch(
                "s",
                &[ChatMessage::user("a"), ChatMessage::assistant("b")],
                &ctx,
            )
            .await
            .unwrap();
        {
            let conn = store.db.write().unwrap();
            let affected = conn
                .execute(
                    "INSERT OR IGNORE INTO conversation_messages
                        (org_id, owner, session_id, seq, role, content)
                     VALUES ('org', 'user:owner', 's', 0, 'user', 'a')",
                    [],
                )
                .unwrap();
            assert_eq!(affected, 0, "colliding seq must be ignored");
        }
        let h = store.recent("s", 10, &ctx).await.unwrap();
        assert_eq!(h.len(), 2);
    }

    #[tokio::test]
    async fn a_session_id_opens_only_the_conversation_of_its_own_participant() {
        let store = ConversationHistoryImpl::new(test_db());
        let people = [("a", "anna"), ("a", "bartek"), ("b", "anna")];
        for (org, user) in people {
            let said = ChatMessage::user(format!("{user} in {org}"));
            store
                .append_batch("shared", &[said], &participant(org, user))
                .await
                .unwrap();
        }

        for (org, user) in people {
            // A nested call carries only the person behind its actor and still
            // continues that person's conversation.
            let mut nested = participant(org, user);
            nested.user_id = None;
            nested.actor_kind = crate::auth::actor::ActorKind::Addon;
            nested.actor_id = Some("addon".into());
            nested.actor_user_id = Some(user.into());
            let reply = ChatMessage::assistant(format!("reply to {user} in {org}"));
            store
                .append_batch("shared", &[reply], &nested)
                .await
                .unwrap();

            let ctx = participant(org, user);
            let texts = |messages: Vec<ChatMessage>| -> Vec<String> {
                messages
                    .iter()
                    .filter_map(|message| message.text().map(str::to_owned))
                    .collect()
            };
            let expected = [
                format!("{user} in {org}"),
                format!("reply to {user} in {org}"),
            ];
            assert_eq!(
                texts(store.recent("shared", 10, &ctx).await.unwrap()),
                expected
            );
            let stored = store.conversation("shared", 10, &ctx).await.unwrap();
            assert_eq!(stored.iter().map(|m| m.seq).collect::<Vec<_>>(), [0, 1]);
            assert_eq!(
                texts(stored.into_iter().map(|m| m.message).collect()),
                expected
            );
            assert_eq!(store.count("shared", &ctx).await.unwrap(), 2);
        }

        // The addon alone, without the person it worked for, is someone else.
        let mut addon = participant("a", "anna");
        addon.user_id = None;
        addon.actor_kind = crate::auth::actor::ActorKind::Addon;
        addon.actor_id = Some("addon".into());
        assert!(store.recent("shared", 10, &addon).await.unwrap().is_empty());
        assert_eq!(store.count("shared", &addon).await.unwrap(), 0);
    }
}
