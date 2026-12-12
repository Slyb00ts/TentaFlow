// =============================================================================
// File: addons/notes/src/drafts.rs
// Purpose: draft note ids. The panel shows a new note before it is saved, so
//          it needs the id up front; the server issues it (random, bound to
//          the user, kept in the node-local `note_drafts`) and creates a note
//          under it only for that user, once. An id the server did not issue
//          to the caller is refused, so nobody can pre-claim an id or learn
//          from a refusal which ids exist.
// Example: let id = drafts::issue(&ctx)?;  ...  db::create_note_with_id(&ctx, &id, new)?;
// =============================================================================

use crate::errors::NotesError;
use tentaflow_addon_sdk::{sql_exec, sql_query_one, SqlValue};

use crate::db::{new_id, now_unix, UserCtx};

/// Drafts older than this are dropped by the service tick.
pub const DRAFT_TTL_SECS: i64 = 7 * 86_400;

/// Statement issuing `id` to `user` at `now`. Pure - tested on SQLite.
pub fn issue_stmt(id: &str, user: &str, now: i64) -> (&'static str, Vec<SqlValue>) {
    (
        "INSERT INTO note_drafts (id, user_id, issued_at) VALUES (?, ?, ?)",
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(user.into()),
            SqlValue::I64(now),
        ],
    )
}

/// Issues a fresh draft id to the acting user.
pub fn issue(ctx: &UserCtx) -> Result<String, NotesError> {
    let id = new_id("note")?;
    let (sql, params) = issue_stmt(&id, &ctx.user_id, now_unix());
    sql_exec(sql, &params).map_err(|e| NotesError::internal("draft write", e))?;
    Ok(id)
}

/// Whether `id` is a draft issued to `user` and not yet saved. Pure - tested
/// on SQLite.
pub fn is_open_stmt(id: &str, user: &str) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT 1 FROM note_drafts WHERE id = ? AND user_id = ?",
        vec![SqlValue::String(id.into()), SqlValue::String(user.into())],
    )
}

/// Whether `id` is an unsaved draft of the acting user. False for every
/// other id, existing note or not.
pub fn is_open(ctx: &UserCtx, id: &str) -> Result<bool, NotesError> {
    let (sql, params) = is_open_stmt(id, &ctx.user_id);
    sql_query_one(sql, &params)
        .map(|r| r.is_some())
        .map_err(|e| NotesError::internal("draft read", e))
}

/// Closes a draft; runs in the transaction creating its note.
pub fn close_stmt(id: &str) -> (String, Vec<SqlValue>) {
    (
        "DELETE FROM note_drafts WHERE id = ?".into(),
        vec![SqlValue::String(id.into())],
    )
}

/// Statement dropping drafts issued before `cutoff`.
pub fn expire_stmt(cutoff: i64) -> (&'static str, Vec<SqlValue>) {
    (
        "DELETE FROM note_drafts WHERE issued_at < ?",
        vec![SqlValue::I64(cutoff)],
    )
}

/// Service tick: drops abandoned drafts.
pub fn expire() {
    let (sql, params) = expire_stmt(now_unix() - DRAFT_TTL_SECS);
    if let Err(e) = sql_exec(sql, &params) {
        tentaflow_addon_sdk::log::warn(&format!("notes: draft expiry failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    /// A draft opens for its user only, closes with its note, and expires.
    #[test]
    fn drafts_are_bound_to_their_user() {
        let conn = testdb::migrated();
        testdb::exec(&conn, &issue_stmt("note_a", "u1", 100));
        testdb::exec(&conn, &issue_stmt("note_b", "u1", 1));
        assert_eq!(testdb::rows(&conn, &is_open_stmt("note_a", "u1")).len(), 1);
        assert!(testdb::rows(&conn, &is_open_stmt("note_a", "u2")).is_empty());
        assert!(testdb::rows(&conn, &is_open_stmt("note_x", "u1")).is_empty());
        testdb::exec(&conn, &close_stmt("note_a"));
        assert!(testdb::rows(&conn, &is_open_stmt("note_a", "u1")).is_empty());
        testdb::exec(&conn, &expire_stmt(50));
        assert!(testdb::rows(&conn, &is_open_stmt("note_b", "u1")).is_empty());
    }
}
