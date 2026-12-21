// ============ File: notes.rs - Publish completed meeting minutes through the Notes addon's document and sharing APIs. ============

use crate::{
    addon::AddonManager,
    db::{repository, DbPool},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use std::{sync::Arc, time::Duration};
use tentaflow_protocol::RosterEntry;
use tracing::{info, warn};

pub(crate) fn record_attendees(db: &DbPool, key: &str, entries: &[RosterEntry]) -> Result<()> {
    let addresses: std::collections::BTreeSet<_> = entries
        .iter()
        .filter(|e| e.status == "joined" && (e.in_stage || e.in_roster))
        .filter_map(|e| e.email.as_deref())
        .map(str::trim)
        .filter(|s| {
            s.len() <= 254
                && s.is_ascii()
                && !s.contains(char::is_whitespace)
                && s.split_once('@').is_some_and(|(local, domain)| {
                    !local.is_empty() && domain.contains('.') && !domain.contains('@')
                })
        })
        .map(str::to_ascii_lowercase)
        .collect();
    if addresses.is_empty() {
        return Ok(());
    }
    let conn = db.write()?;
    let tx = conn.unchecked_transaction()?;
    for email in addresses {
        // Count all matches before excluding the owner. Never guess which account an alias belongs to.
        tx.execute(
            "INSERT OR IGNORE INTO meeting_note_attendees(session_id,user_id,email)
             SELECT e.session_id, min(u.id), ?2 FROM meeting_note_exports e
             JOIN meeting_sessions s ON s.id=e.session_id
             JOIN org_memberships m ON m.org_id=e.org_id
             JOIN user_accounts u ON u.id=m.user_id
             WHERE s.meeting_key=?1 AND e.published_at IS NULL AND s.status!='ended'
               AND u.is_active=1 AND lower(trim(u.email))=?2
             GROUP BY e.session_id,s.owner_user_id HAVING count(*)=1 AND min(u.id)<>s.owner_user_id",
             params![key,email])?;
    }
    tx.commit()?;
    Ok(())
}

fn readers(db: &DbPool, session: i64) -> Result<Vec<String>> {
    // Recheck identity and membership after the meeting, including during delayed retries.
    let conn = db.read()?;
    let mut stmt = conn.prepare(
        "SELECT a.user_id FROM meeting_note_attendees a
         JOIN meeting_note_exports e ON e.session_id=a.session_id
         JOIN org_memberships m ON m.org_id=e.org_id
         JOIN user_accounts u ON u.id=m.user_id AND u.is_active=1 AND lower(trim(u.email))=a.email
         WHERE a.session_id=?1 GROUP BY a.user_id HAVING count(*)=1 AND min(u.id)=a.user_id
         ORDER BY a.user_id",
    )?;
    let rows = stmt.query_map([session], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn publish(db: &DbPool, manager: &AddonManager, session: i64) -> Result<()> {
    let (org, owner, note, title, pinned): (String,String,String,String,Option<String>)=db.read()?.query_row(
        "SELECT e.org_id,s.owner_user_id,e.note_id,coalesce(nullif(trim(s.title),''),'Spotkanie') || ' · ' || substr(s.started_at,1,16),e.addon_id
         FROM meeting_note_exports e JOIN meeting_sessions s ON s.id=e.session_id
         WHERE e.session_id=?1 AND e.published_at IS NULL AND s.status='ended'",[session],
         |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    ensure!(
        repository::is_active_org_member(db, &org, &owner)?,
        "Meeting owner is not an active member"
    );
    let addon = {
        let conn = db.read()?;
        let mut stmt = conn.prepare(
            "SELECT addon_id FROM addons WHERE package_id='notes' AND is_enabled=1
           AND (org_id IS NULL OR org_id='' OR org_id=?1) AND (?2 IS NULL OR addon_id=?2)",
        )?;
        let ids = stmt
            .query_map(params![org, pinned], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(
            ids.len() == 1,
            "Expected a single enabled Notes instance for the organization"
        );
        ids.into_iter().next().context("Missing Notes instance")?
    };
    db.write()?.execute(
        "UPDATE meeting_note_exports SET addon_id=?2 WHERE session_id=?1 AND addon_id IS NULL",
        params![session, addon],
    )?;
    let (text,decisions):(String,String)=db.read()?.query_row(
        "SELECT summary_text,decisions_text FROM meeting_summaries WHERE session_id=?1 AND stage='final' ORDER BY id DESC LIMIT 1",
        [session],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let mut body = format!("## Protokół końcowy\n\n{}", text.trim());
    if !decisions.trim().is_empty() {
        body.push_str("\n\n## Kluczowe decyzje\n");
        for line in decisions.lines().filter(|l| !l.trim().is_empty()) {
            body.push_str(&format!("\n- {}", line.trim()));
        }
    }
    let tasks = repository::transcripts::list_action_items_for_meeting(db, session, None)?;
    if !tasks.is_empty() {
        body.push_str("\n\n## Zadania\n");
        for task in tasks {
            let who = if task.owner.trim().is_empty() {
                "Nie przypisano"
            } else {
                task.owner.trim()
            };
            body.push_str(&format!("\n- **{who}** — {}", task.task.trim()));
            if let Some(d) = task.deadline {
                body.push_str(&format!(" ({d})"));
            }
            match task.status.as_str() {
                "done" => body.push_str(" — wykonano"),
                "cancelled" => body.push_str(" — anulowano"),
                _ => {}
            }
        }
    }
    let recipients = readers(db, session)?;
    manager.publish_minutes(
        &addon,
        &owner,
        &org,
        &serde_json::json!({
            "note_id":note,"title":title,"content":body,"readers":recipients,"tags":["spotkania"]
        }),
    )?;
    let conn = db.write()?;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE meeting_note_exports SET published_at=datetime('now') WHERE session_id=?1",
        [session],
    )?;
    tx.execute(
        "DELETE FROM meeting_note_attendees WHERE session_id=?1",
        [session],
    )?;
    tx.commit()?;
    info!(
        session,
        readers = recipients.len(),
        "Published final minutes to Notes"
    );
    Ok(())
}

fn process(db: &DbPool, manager: &AddonManager) -> Result<()> {
    let pending:Option<i64>=db.read()?.query_row(
        "SELECT e.session_id FROM meeting_note_exports e JOIN meeting_sessions s ON s.id=e.session_id
         WHERE s.status='ended' AND e.published_at IS NULL AND e.next_attempt<=unixepoch()
         AND EXISTS (SELECT 1 FROM meeting_summaries n WHERE n.session_id=s.id AND n.stage='final' AND trim(n.summary_text)<>'')
         ORDER BY e.next_attempt,e.session_id LIMIT 1",[],|r|r.get(0)).optional()?;
    if let Some(session) = pending {
        if let Err(err) = publish(db, manager, session) {
            db.write()?.execute(
                "UPDATE meeting_note_exports SET attempts=attempts+1,
                 next_attempt=unixepoch()+min(3600,15 << min(attempts,8)) WHERE session_id=?1",
                [session],
            )?;
            warn!(session,%err,"Meeting minutes pending publication to Notes");
        }
    }
    Ok(())
}

pub(crate) fn start(db: &DbPool, manager: &Arc<AddonManager>) {
    let manager = Arc::downgrade(manager);
    let pool = Arc::downgrade(db);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let (Some(db), Some(manager)) = (pool.upgrade(), manager.upgrade()) else {
                break;
            };
            match tokio::task::spawn_blocking(move || process(&db, &manager)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => warn!(%err,"Meeting publication queue failed"),
                Err(err) => warn!(%err,"Meeting publication worker failed"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::org::DEFAULT_ORG_ID;

    #[test]
    fn attendance_requires_unique_active_membership_at_capture_and_publication() -> Result<()> {
        let db = crate::db::init(std::path::Path::new(":memory:"))?;
        let member = |username: &str, email: &str| {
            repository::create_user_account_with_rights(
                &db,
                &repository::NewUserAccount {
                    username,
                    email,
                    password_hash: "hash",
                    display_name: username,
                    role: "user",
                },
                &[],
            )
        };
        let owner = member("owner", "owner@example.org")?;
        let attendee = member("attendee", "Person@example.org")?;
        let session = repository::transcripts::get_or_create_session(&db, "meeting", None, None)?;
        db.write()?.execute(
            "UPDATE meeting_sessions SET status='joined',owner_user_id=?1 WHERE id=?2",
            params![owner, session],
        )?;
        db.write()?.execute(
            "INSERT INTO meeting_note_exports(session_id,org_id,note_id) VALUES(?1,?2,'note_a')",
            params![session, DEFAULT_ORG_ID],
        )?;
        let entry = RosterEntry {
            speaker_id: "tile".into(),
            speaker_name: Some("owner@example.org".into()),
            email: Some(" person@EXAMPLE.org ".into()),
            status: "joined".into(),
            last_spoken_ago_sec: None,
            has_video: false,
            has_audio: true,
            in_stage: true,
            in_roster: false,
        };
        record_attendees(&db, "meeting", std::slice::from_ref(&entry))?;
        record_attendees(&db, "meeting", &[])?;
        assert_eq!(readers(&db, session)?, vec![attendee.clone()]);
        let duplicate = member("duplicate", "person@example.org")?;
        assert!(readers(&db, session)?.is_empty());
        repository::update_user_account(&db, &attendee, "attendee", "other@example.org", true)?;
        assert!(readers(&db, session)?.is_empty());
        repository::update_user_account(&db, &duplicate, "duplicate", "person@example.org", false)?;
        record_attendees(&db, "meeting", &[entry])?;
        assert!(readers(&db, session)?.is_empty());
        Ok(())
    }
}
