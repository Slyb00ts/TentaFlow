// ============ File: project_chat_access.rs - Revoke displayed project answers without streaming their contents ============

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use tentaflow_protocol::{message_body::MessageBody, project_studio::ProjectStudioPayload};

use super::{
    push_chunk, HandlerContext, ProjectArea, ProjectPermissionLevel, SessionAuthKind,
    StreamEndGuard, StreamHandlerMeta, Subscription, CS_REVALIDATE_EVERY,
};
use crate::addon::knowledge::project::{self, Access};
use crate::db::models::ConversationOwner;
use crate::dispatch::project_studio::{require_project, require_read};
use crate::project_studio::{citations::Evidence, repository};

/// A page and its conversation previews share one set of exact row ids.
/// A request cannot probe another reader's sessions: an unknown id, another
/// user's row and a revoked answer are indistinguishable on the wire.
fn answers(
    db: &rusqlite::Connection,
    owner: &ConversationOwner,
    sessions: &[&str],
    ids: &[i64],
) -> anyhow::Result<HashMap<String, Evidence>> {
    let mut statement = db.prepare(
        "SELECT m.id, m.payload_kind, m.payload_ref FROM json_each(?1) i \
         JOIN conversation_messages m ON m.id=i.value \
         WHERE m.session_id IN (SELECT value FROM json_each(?2)) \
         AND m.org_id=?3 AND m.owner=?4 \
         AND m.role='assistant' AND m.document_access IS NULL",
    )?;
    let rows = statement.query_map(
        [
            serde_json::to_string(ids)?.as_str(),
            &serde_json::to_string(sessions)?,
            owner.org_id(),
            owner.principal(),
        ],
        |row| Ok((row.get::<_, i64>(0)?.to_string(), Evidence::from_row(row)?)),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn subscribe(req: MessageBody, ctx: HandlerContext, sub: Arc<Subscription>) {
    tokio::spawn(async move {
        let _guard = StreamEndGuard::new(sub.clone());
        let MessageBody::ProjectStudioBody(ProjectStudioPayload::ChatAccessWatchRequest {
            project_id,
            message_ids,
        }) = req
        else {
            return;
        };
        if message_ids.is_empty() || message_ids.len() > 4096 {
            return;
        }
        let Ok(ids) = message_ids
            .iter()
            .map(|id| id.parse::<i64>())
            .collect::<Result<Vec<_>, _>>()
        else {
            return;
        };
        let Ok(org) = require_read(&ctx) else { return };
        let permitted = || {
            require_read(&ctx).is_ok()
                && require_project(
                    &ctx,
                    org,
                    &project_id,
                    ProjectArea::Chat,
                    ProjectPermissionLevel::Read,
                )
                .is_ok_and(|(_, access)| access.can_read_linked_notes)
        };
        if !permitted() {
            return;
        }
        let (observer, mut documents) = project::subscribe(&org.org_id);
        let mut membership = repository::project_access_changes();
        let updates = async {
            // Load immutable evidence once. Neither an idle timer nor a
            // materialization should ever scan conversation history.
            let evidence = {
                let Ok(chats) = repository::list_chats(&project_id, &org.user_id) else {
                    return;
                };
                let sessions: Vec<_> = chats.iter().map(|chat| chat.session_id.as_str()).collect();
                let Ok(db) = ctx.state.db.read() else { return };
                let owner = ConversationOwner::user(&org.org_id, &org.user_id);
                let Ok(evidence) = answers(&db, &owner, &sessions, &ids) else {
                    return;
                };
                evidence
            };
            let sources: BTreeSet<_> = evidence
                .values()
                .flat_map(Evidence::sources)
                .map(|(addon, source)| (addon.to_owned(), source.to_owned()))
                .collect();
            let check_sources = !sources.is_empty();
            observer.restrict_to(sources.iter().map(|(addon, _)| addon.clone()).collect());
            let mut grants = None;
            let mut dirty = true;
            let mut first = true;
            loop {
                if !permitted() {
                    return;
                }
                if check_sources && (!dirty || grants.is_none()) {
                    let Ok((next, remote)) =
                        Access::chat_sources(&org.org_id, &org.user_id, &project_id, &sources)
                            .await
                    else {
                        return;
                    };
                    let current = (next, remote);
                    dirty = remote || grants.as_ref() != Some(&current);
                    grants = Some(current);
                }
                if dirty {
                    let visible = Evidence::visible(
                        &org.org_id,
                        &org.user_id,
                        &project_id,
                        evidence.values(),
                    )
                    .await;
                    let hidden: Vec<_> = message_ids
                        .iter()
                        .filter(|id| !evidence.get(*id).is_some_and(|row| row.allows(&visible)))
                        .cloned()
                        .collect();
                    if first || !hidden.is_empty() {
                        let revoked = !hidden.is_empty();
                        let payload = ProjectStudioPayload::ChatVisibility {
                            hidden_message_ids: hidden,
                        };
                        if push_chunk(&sub, MessageBody::ProjectStudioBody(payload)).is_err()
                            || revoked
                        {
                            return;
                        }
                        first = false;
                    }
                }
                dirty = tokio::select! {
                    _ = documents.changed(), if check_sources => {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        documents.mark_unchanged();
                        true
                    },
                    _ = membership.changed() => false,
                    _ = tokio::time::sleep(CS_REVALIDATE_EVERY) => false,
                };
            }
        };
        tokio::select! {
            biased;
            _ = sub.cancelled.cancelled() => {},
            _ = sub.tx.closed() => {},
            _ = updates => {},
        }
    });
}

inventory::submit! {
    StreamHandlerMeta {
        variant_name: "ProjectStudioChatAccessWatchRequest",
        required_auth: SessionAuthKind::UserSession,
        handler_fn: subscribe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_readers_project_answers_can_be_watched() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_messages (
                id INTEGER PRIMARY KEY, org_id TEXT, owner TEXT, session_id TEXT, role TEXT, payload_kind TEXT, payload_ref TEXT, document_access TEXT
            );
            INSERT INTO conversation_messages VALUES
              (1, 'org', 'user:me', 'own', 'assistant', 'project_chat', '[[\"addon:a/notes\",\"doc\"]]', NULL),
              (2, 'org', 'user:me', 'other', 'assistant', 'project_chat', '[]', NULL),
              (3, 'org', 'user:me', 'own', 'user', 'project_chat', '[]', NULL),
              (4, 'org', 'user:me', 'own', 'assistant', NULL, NULL, 'protected'),
              (5, 'org', 'user:me', 'own', 'assistant', NULL, NULL, NULL),
              (7, 'org', 'user:them', 'own', 'assistant', 'project_chat', '[]', NULL),
              (8, 'elsewhere', 'user:me', 'own', 'assistant', 'project_chat', '[]', NULL),
              (9, NULL, NULL, 'own', 'assistant', 'project_chat', '[]', NULL);"
        ).unwrap();
        let me = ConversationOwner::user("org", "me");
        let rows = answers(&db, &me, &["own"], &[1, 2, 3, 4, 6, 7, 8, 9]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows["1"].sources().collect::<Vec<_>>(), [("a", "notes")]);
        assert!(!rows["1"].allows(&Default::default()));
        assert!(answers(&db, &me, &[], &[1, 2, 3, 4, 5]).unwrap().is_empty());
    }
}
