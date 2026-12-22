// =============================================================================
// File: addons/notes/src/drafts.rs
// Purpose: signed panel reservations and node-local unsaved drafts.
// =============================================================================

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tentaflow_addon_sdk::{sql_exec, sql_query, sql_query_one, SqlValue};

use crate::db::{now_unix, UserCtx};
use crate::errors::NotesError;

pub const DRAFT_TTL_SECS: i64 = 7 * 86_400;
const EXPIRE_MARGIN_SECS: i64 = 86_400;

pub const INSERT_KEY: &str = "INSERT OR IGNORE INTO note_draft_key (id, k) VALUES (1, ?)";

fn key() -> Result<[u8; 32], NotesError> {
    let read = || {
        sql_query_one("SELECT k FROM note_draft_key WHERE id = 1", &[])
            .map_err(|e| NotesError::internal("draft key read", e))
    };
    let row = match read()? {
        Some(row) => row,
        None => {
            sql_exec(
                INSERT_KEY,
                &[SqlValue::String(crate::node::random_hex(32)?)],
            )
            .map_err(|e| NotesError::internal("draft key write", e))?;
            read()?.ok_or_else(|| NotesError::internal("draft key", "missing"))?
        }
    };
    let mut bytes = [0; 32];
    hex::decode_to_slice(row[0].as_str().unwrap_or_default(), &mut bytes)
        .map_err(|e| NotesError::internal("draft key", e))?;
    Ok(bytes)
}

fn mac(key: &[u8; 32], user: &str, random: &[u8; 16], time: u32) -> Hmac<Sha256> {
    let mut h = Hmac::<Sha256>::new_from_slice(key).expect("32-byte HMAC key");
    h.update(user.as_bytes());
    h.update(&[0]);
    h.update(random);
    h.update(&time.to_be_bytes());
    h
}

fn signed_id(key: &[u8; 32], user: &str, random: &[u8; 16], time: u32) -> String {
    let tag = mac(key, user, random, time).finalize().into_bytes();
    format!(
        "note_{}_{time:08x}_{}",
        hex::encode(random),
        hex::encode(&tag[..8])
    )
}

pub fn reserve(ctx: &UserCtx) -> Result<String, NotesError> {
    let random = crate::node::random_bytes(16)?
        .try_into()
        .expect("16 random bytes");
    Ok(signed_id(&key()?, &ctx.user_id, &random, now_unix() as u32))
}

fn verify(key: &[u8; 32], user: &str, id: &str) -> Option<i64> {
    let (random, suffix) = id.strip_prefix("note_")?.split_once('_')?;
    let (time, tag) = suffix.split_once('_')?;
    // verify_truncated_left also accepts shorter tags. Require the exact wire shape.
    if (random.len(), time.len(), tag.len()) != (32, 8, 16)
        || ![random, time, tag].iter().all(|s| {
            s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
    {
        return None;
    }
    let time = u32::from_str_radix(time, 16).ok()?;
    let mut bytes = [0; 16];
    hex::decode_to_slice(random, &mut bytes).ok()?;
    mac(key, user, &bytes, time)
        .verify_truncated_left(&hex::decode(tag).ok()?)
        .ok()?;
    Some(i64::from(time))
}

pub fn issued_to(ctx: &UserCtx, id: &str) -> Result<bool, NotesError> {
    Ok(verify(&key()?, &ctx.user_id, id).is_some())
}

fn valid_time(t: i64, now: i64, reserved: bool) -> bool {
    reserved || (t <= now + 300 && now - t < DRAFT_TTL_SECS)
}

pub fn claim_stmt(
    id: &str,
    user: &str,
    now: i64,
    issued: i64,
    folder: Option<&str>,
) -> (&'static str, Vec<SqlValue>) {
    (
        "INSERT INTO note_drafts (id,user_id,issued_at,folder_id) VALUES (?,?,MAX(?,?),?) \
      ON CONFLICT(id) DO UPDATE SET issued_at = MAX(note_drafts.issued_at, excluded.issued_at), \
      folder_id = COALESCE(excluded.folder_id, note_drafts.folder_id) \
      WHERE note_drafts.user_id = excluded.user_id",
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(user.into()),
            SqlValue::I64(now),
            SqlValue::I64(issued),
            folder.map_or(SqlValue::Null, |v| SqlValue::String(v.into())),
        ],
    )
}

pub const TOUCH: &str =
    "UPDATE note_drafts SET issued_at = MAX(issued_at, ?), folder_id = COALESCE(?, folder_id) WHERE id = ? AND user_id = ?";

/// A live row is stronger evidence than a tag. Never recreate an expired row
/// using the old folder read before a concurrent expiry.
pub fn claim(
    ctx: &UserCtx,
    id: &str,
    reserved: bool,
    folder: Option<&str>,
) -> Result<(), NotesError> {
    let now = now_unix();
    if is_open(ctx, id)?.is_some() {
        let touched = sql_exec(
            TOUCH,
            &[
                SqlValue::I64(now),
                folder.map_or(SqlValue::Null, |v| SqlValue::String(v.into())),
                SqlValue::String(id.into()),
                SqlValue::String(ctx.user_id.clone()),
            ],
        )
        .map_err(|e| NotesError::internal("draft touch", e))?;
        if touched.rows_affected == 1 {
            return Ok(());
        }
    }
    let issued = verify(&key()?, &ctx.user_id, id)
        .filter(|t| valid_time(*t, now, reserved))
        .ok_or(NotesError::UnknownDraft)?;
    if sql_query_one(
        "SELECT 1 FROM notes WHERE id = ?",
        &[SqlValue::String(id.into())],
    )
    .map_err(|e| NotesError::internal("draft spent", e))?
    .is_some()
    {
        return Err(NotesError::UnknownDraft);
    }
    let (sql, params) = claim_stmt(id, &ctx.user_id, now, issued, folder);
    let result = sql_exec(sql, &params).map_err(|e| NotesError::internal("draft claim", e))?;
    if result.rows_affected != 1 {
        return Err(NotesError::UnknownDraft);
    }
    Ok(())
}

/// Whether `id` is a draft issued to `user` with no note under it yet.
/// Core writes the note row with the draft's first edit, so the row itself
/// is what spends the draft. Pure - tested on SQLite.
pub fn is_open_stmt(id: &str, user: &str) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT d.folder_id FROM note_drafts d WHERE d.id = ? AND d.user_id = ? \
         AND NOT EXISTS (SELECT 1 FROM notes n WHERE n.id = d.id)",
        vec![SqlValue::String(id.into()), SqlValue::String(user.into())],
    )
}

pub struct Draft {
    pub folder: Option<String>,
}

pub fn is_open(ctx: &UserCtx, id: &str) -> Result<Option<Draft>, NotesError> {
    let (sql, params) = is_open_stmt(id, &ctx.user_id);
    sql_query_one(sql, &params)
        .map(|r| {
            r.map(|r| Draft {
                folder: r[0].as_str().map(str::to_owned),
            })
        })
        .map_err(|e| NotesError::internal("draft read", e))
}

pub fn expire_stmt(id: &str, user: &str, cutoff: i64) -> (&'static str, Vec<SqlValue>) {
    (
        "DELETE FROM note_drafts WHERE id = ? AND user_id = ? AND issued_at < ?",
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(user.into()),
            SqlValue::I64(cutoff),
        ],
    )
}

pub fn expire() {
    let cutoff = now_unix() - DRAFT_TTL_SECS - EXPIRE_MARGIN_SECS;
    let rows = match sql_query(
        "SELECT id, user_id FROM note_drafts WHERE issued_at < ? LIMIT 256",
        &[SqlValue::I64(cutoff)],
    ) {
        Ok(rows) => rows,
        Err(e) => {
            return tentaflow_addon_sdk::log::warn(&format!("notes: draft expiry read failed: {e}"))
        }
    };
    for row in rows {
        let (Some(id), Some(user)) = (row[0].as_str(), row[1].as_str()) else {
            continue;
        };
        let (sql, params) = expire_stmt(id, user, cutoff);
        match sql_exec(sql, &params) {
            Ok(r) if r.rows_affected == 1 => crate::ui_workspace::draft_expired(user, id),
            Ok(_) => (),
            Err(e) => tentaflow_addon_sdk::log::warn(&format!("notes: draft expiry failed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    /// A draft opens for its user only, is spent once its note exists, and
    /// expires.
    #[test]
    fn drafts_are_bound_to_their_user() {
        let conn = testdb::migrated();
        testdb::exec(&conn, &claim_stmt("note_a", "u1", 100, 1, Some("F")));
        testdb::exec(&conn, &claim_stmt("note_b", "u1", 1, 1, None));
        assert_eq!(testdb::rows(&conn, &is_open_stmt("note_a", "u1")).len(), 1);
        assert!(testdb::rows(&conn, &is_open_stmt("note_a", "u2")).is_empty());
        assert!(testdb::rows(&conn, &is_open_stmt("note_x", "u1")).is_empty());
        assert_eq!(
            testdb::exec(&conn, &claim_stmt("note_a", "u2", 200, 1, None)),
            0
        );
        testdb::exec(&conn, &claim_stmt("note_a", "u1", 90, 1, None));
        assert_eq!(
            testdb::rows(&conn, &is_open_stmt("note_a", "u1"))[0][0].as_str(),
            Some("F")
        );
        assert_eq!(testdb::exec(&conn, &expire_stmt("note_a", "u1", 95)), 0);
        testdb::exec(
            &conn,
            &crate::db::insert_note_stmt(
                "note_a",
                "org",
                "u1",
                Some("F"),
                "{}",
                &crate::db::Stamp {
                    ms: 1,
                    node: "a".into(),
                },
            ),
        );
        assert_eq!(testdb::exec(&conn, &expire_stmt("note_a", "u1", 200)), 0);
        assert!(testdb::rows(&conn, &is_open_stmt("note_a", "u1")).is_empty());
        testdb::exec(&conn, &expire_stmt("note_b", "u1", 50));
        assert!(testdb::rows(&conn, &is_open_stmt("note_b", "u1")).is_empty());
    }

    #[test]
    fn renewed_draft_keeps_its_folder_and_expiry_survives_clock_rollback() {
        let conn = testdb::migrated();
        let issued = 500;
        let id = signed_id(&[7; 32], "user", &[11; 16], issued as u32);
        testdb::exec(
            &conn,
            &claim_stmt(&id, "user", issued - 100, issued, Some("F")),
        );
        let mut last = issued;
        for _ in 0..4 {
            assert_eq!(testdb::exec(&conn, &expire_stmt(&id, "user", last)), 0);
            last += 6 * 86400;
            let touched = conn
                .execute(TOUCH, rusqlite::params![last, None::<String>, id, "user"])
                .unwrap();
            assert_eq!(touched, 1);
            assert_eq!(testdb::exec(&conn, &expire_stmt(&id, "user", last - 1)), 0);
        }
        assert_eq!(
            testdb::rows(&conn, &is_open_stmt(&id, "user"))[0][0].as_str(),
            Some("F")
        );
        let expiry = last + DRAFT_TTL_SECS + EXPIRE_MARGIN_SECS + 1;
        assert_eq!(
            testdb::exec(
                &conn,
                &expire_stmt(&id, "user", expiry - DRAFT_TTL_SECS - EXPIRE_MARGIN_SECS)
            ),
            1
        );
        assert!(!valid_time(issued, expiry - 120, false));
        assert!(!valid_time(last, expiry - 120, false));
    }

    #[test]
    fn only_a_current_reservation_can_outlive_its_signed_window() {
        let key = [42; 32];
        let id = signed_id(&key, "u1", &[9; 16], 100);
        assert_eq!(
            id,
            "note_09090909090909090909090909090909_00000064_b86b47b49cdbd09c"
        );
        assert!(tentaflow_sdk_spec::protocol::ui::panel::is_persist_id(&id));
        assert!(crate::ui::valid_note_id(&id));
        assert_eq!(verify(&key, "u1", &id), Some(100));
        assert_eq!(verify(&key, "u2", &id), None);
        assert_eq!(verify(&key, "u1", &id[..61]), None);
        assert_eq!(verify(&key, "u1", &format!("{id}00")), None);
        assert_eq!(
            verify(&key, "u1", &id.replace("_00000064_", "_00000065_")),
            None
        );
        assert!(!valid_time(100, 100 + DRAFT_TTL_SECS, false));
        assert!(valid_time(100, 100 + DRAFT_TTL_SECS, true));
        assert!(!valid_time(401, 100, false));
    }
}
