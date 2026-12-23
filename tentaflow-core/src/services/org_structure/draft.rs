//! The unsaved draft of the structure editor, one per administrator.
//!
//! It is what a person is typing, not a fact about the organization: it stays on
//! the node they work on, never replicates and is not in the audit trail. The
//! content is the screen's own and is not read here - it becomes operations only
//! when the screen sends them as a batch, which checks every one of them.

use rusqlite::OptionalExtension;

use super::error::{OrgStructureError as E, Result};
use crate::db::DbPool;

/// A batch travels in one frame of 900 KiB, so a larger draft could not be saved.
pub const MAX_DRAFT_BYTES: usize = 900 * 1024;

pub struct StoredDraft {
    pub payload: String,
    pub updated_at_ms: i64,
}

pub fn read(pool: &DbPool, org_id: &str, user_id: &str) -> Result<Option<StoredDraft>> {
    let conn = pool.read().map_err(|e| E::Db(e.to_string()))?;
    Ok(conn
        .query_row(
            "SELECT payload, updated_at_ms FROM org_structure_drafts \
             WHERE org_id = ?1 AND user_id = ?2",
            [org_id, user_id],
            |r| {
                Ok(StoredDraft {
                    payload: r.get(0)?,
                    updated_at_ms: r.get(1)?,
                })
            },
        )
        .optional()?)
}

/// Replaces the draft; `None` throws it away.
pub fn write(pool: &DbPool, org_id: &str, user_id: &str, payload: Option<&str>) -> Result<i64> {
    let now = chrono::Utc::now().timestamp_millis();
    let conn = pool.write().map_err(|e| E::Db(e.to_string()))?;
    match payload {
        Some(payload) if payload.len() > MAX_DRAFT_BYTES => {
            return Err(E::InvalidValue {
                field: "payload",
                reason: format!("larger than {MAX_DRAFT_BYTES} bytes"),
            })
        }
        Some(payload) => conn.execute(
            "INSERT INTO org_structure_drafts (org_id, user_id, payload, updated_at_ms) \
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(org_id, user_id) DO UPDATE SET \
             payload = excluded.payload, updated_at_ms = excluded.updated_at_ms",
            rusqlite::params![org_id, user_id, payload, now],
        )?,
        None => conn.execute(
            "DELETE FROM org_structure_drafts WHERE org_id = ?1 AND user_id = ?2",
            [org_id, user_id],
        )?,
    };
    Ok(now)
}
