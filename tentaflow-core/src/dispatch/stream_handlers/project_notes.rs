// ============ File: project_notes.rs - Stream authorized linked documents for one visible Studio page ============

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tentaflow_protocol::{message_body::MessageBody, project_studio::ProjectStudioPayload};

use super::{
    push_chunk, HandlerContext, SessionAuthKind, StreamEndGuard, StreamHandlerMeta, Subscription,
    CS_REVALIDATE_EVERY,
};
use crate::dispatch::project_studio::{notes_list, require_read, NotesPage};

fn frame(page: &NotesPage, previous: Option<&NotesPage>) -> ProjectStudioPayload {
    let Some(previous) = previous else {
        return ProjectStudioPayload::NotesListResponse {
            notes: page.notes.clone(),
            total: page.total,
        };
    };
    // A changed timestamp can move one row past every other row. Reuse
    // positions across that move without repeating private titles or names.
    let known: HashMap<_, _> = previous
        .notes
        .iter()
        .enumerate()
        .map(|(i, note)| ((&note.addon_id, &note.doc_id), (i, note)))
        .collect();
    let mut changed = Vec::new();
    let mut order = Vec::with_capacity(page.notes.len());
    for note in &page.notes {
        let index = match known.get(&(&note.addon_id, &note.doc_id)) {
            Some((index, old)) if *old == note => *index,
            _ => {
                let index = previous.notes.len() + changed.len();
                changed.push(note.clone());
                index
            }
        };
        order.push(index as u32);
    }
    ProjectStudioPayload::NotesChanges {
        order,
        changed,
        total: page.total,
    }
}

fn subscribe(req: MessageBody, ctx: HandlerContext, sub: Arc<Subscription>) {
    tokio::spawn(async move {
        let _guard = StreamEndGuard::new(sub.clone());
        let MessageBody::ProjectStudioBody(ProjectStudioPayload::NotesWatchRequest {
            project_id,
            search,
            offset,
            limit,
        }) = req
        else {
            return;
        };
        let Ok(org) = require_read(&ctx) else {
            return;
        };
        // Subscribe first so a commit racing the initial read is never lost.
        let (observer, mut documents) = crate::addon::knowledge::project::subscribe(&org.org_id);
        let mut membership = crate::project_studio::repository::project_access_changes();
        let updates = async {
            let mut shown = None;
            loop {
                let Ok((page, grants)) =
                    notes_list(&ctx, &project_id, &search, offset, limit).await
                else {
                    return;
                };
                if require_read(&ctx).is_err() {
                    return;
                }
                observer.restrict(&grants);
                // Neither the existence nor the timing of another reader's
                // activity is a reason to send a message to this one.
                let stale = membership.has_changed().unwrap_or(true)
                    || documents.has_changed().unwrap_or(true);
                if shown.as_ref() != Some(&page) && !stale {
                    let payload = frame(&page, shown.as_ref());
                    if push_chunk(&sub, MessageBody::ProjectStudioBody(payload)).is_err() {
                        return;
                    }
                    shown = Some(page);
                }
                loop {
                    tokio::select! {
                        _ = documents.changed() => {
                            // A materialization can queue several related table
                            // writes. Bound the debounce even while typing.
                            tokio::time::sleep(Duration::from_millis(120)).await;
                            documents.mark_unchanged();
                            break;
                        }
                        _ = membership.changed() => {}
                        _ = tokio::time::sleep(CS_REVALIDATE_EVERY) => {}
                    }
                    if require_read(&ctx).is_err() {
                        return;
                    }
                    match grants
                        .needs_refresh(&org.org_id, &org.user_id, &project_id)
                        .await
                    {
                        Ok(false) if !stale => continue,
                        Ok(_) => break,
                        Err(_) => return,
                    }
                }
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
        variant_name: "ProjectStudioNotesWatchRequest",
        required_auth: SessionAuthKind::UserSession,
        handler_fn: subscribe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::project_studio::ProjectNoteInfo;

    #[test]
    fn updated_page_reuses_only_unchanged_sources_and_drops_revoked_rows() {
        let entry = |addon: &str, title: &str| ProjectNoteInfo {
            addon_id: addon.into(),
            doc_id: "same-id".into(),
            title: title.into(),
            author: "author".into(),
            updated_ms: 20,
        };
        let last = NotesPage {
            notes: vec![
                entry("first", "unchanged"),
                entry("second", "old"),
                entry("third", "revoked"),
            ],
            total: 3,
        };
        let current = NotesPage {
            notes: vec![entry("second", "edited"), entry("first", "unchanged")],
            total: 2,
        };
        assert_eq!(
            frame(&current, Some(&last)),
            ProjectStudioPayload::NotesChanges {
                order: vec![3, 0],
                changed: vec![entry("second", "edited")],
                total: 2,
            }
        );
    }
}
