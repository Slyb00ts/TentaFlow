// =============================================================================
// File: addons/notes/src/tags.rs
// Purpose: tag rename, merge and delete over the acting user's own notes
//          (owner decision D8). A rename into an existing tag is the merge.
//          Candidates come from a scan of the notes' own text and props, so
//          a note the node-local index does not cover yet is not missed.
//          Each note is rewritten by key: `#old` in the text (outside code,
//          links and embeds, nested `#old/...` included) and the explicit
//          tags in props_json, both stamped last-writer-wins; the index is
//          then derived from what is stored. Runs as a job.
// Example: tags::rename(&ctx, "projekt", "praca", &mut |done, total| {})?;
// =============================================================================

use crate::errors::NotesError;
use tentaflow_addon_sdk::{sql_query, SqlValue};

use crate::db::{self, run_transaction, UserCtx};
use crate::{index, markup};

/// Notes rewritten per transaction.
const BATCH: usize = 25;

/// A tag as the user typed it, in normal form.
pub fn validate(tag: &str) -> Result<String, NotesError> {
    markup::normalize_tag(tag).ok_or(NotesError::TagInvalid)
}

/// Explicit tags after renaming `from` (and its nested tags) to `to`, or
/// dropping them when `to` is `None`. Sorted, unique. Pure - unit-tested.
pub fn rewrite_explicit(tags: &[String], from: &str, to: Option<&str>) -> Vec<String> {
    let nested = format!("{from}/");
    let mut out: Vec<String> = tags
        .iter()
        .filter_map(|t| {
            if t == from {
                to.map(str::to_string)
            } else if let Some(rest) = t.strip_prefix(&nested) {
                to.map(|new| format!("{new}/{rest}"))
            } else {
                Some(t.clone())
            }
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Notes scanned per page when looking for a tag.
const SCAN_PAGE: i64 = 200;

/// One page of the acting user's notes (trash included, tombstones not)
/// after `after` by id. The candidates come from the notes themselves, not
/// from the node-local tag index, which may not cover a note yet. Pure -
/// tested on SQLite.
pub fn scan_stmt(owner: &str, after: &str) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT id, content, props_json FROM notes \
         WHERE owner_user_id = ? AND purged_at IS NULL AND id > ? ORDER BY id LIMIT ?",
        vec![
            SqlValue::String(owner.to_string()),
            SqlValue::String(after.to_string()),
            SqlValue::I64(SCAN_PAGE),
        ],
    )
}

/// Whether a note with this text and props holds `from`. Pure - unit-tested.
pub fn holds_tag(content: &str, props_json: &str, from: &str) -> bool {
    let explicit = index::explicit_tags(props_json);
    markup::rewrite_tag(content, from, None).is_some()
        || rewrite_explicit(&explicit, from, None) != sorted(explicit)
}

fn sorted(mut tags: Vec<String>) -> Vec<String> {
    tags.sort();
    tags.dedup();
    tags
}

/// The stamped last-writer-wins update rewriting one note, `None` when it
/// holds nothing to change. The derived index follows from what is stored
/// after the write. Pure - tested on SQLite.
pub fn rewrite_note_stmt(
    target: &db::WriteTarget,
    from: &str,
    to: Option<&str>,
    stamp: &db::Stamp,
) -> Option<(String, Vec<SqlValue>)> {
    let explicit = index::explicit_tags(&target.props_json);
    let new_explicit = rewrite_explicit(&explicit, from, to);
    let new_content = markup::rewrite_tag(&target.content, from, to);
    let new_props = (new_explicit != sorted(explicit))
        .then(|| db::props_with_tags_of(&target.props_json, &new_explicit));
    let mut fields = Vec::new();
    if let Some(text) = new_content.as_deref() {
        fields.push(db::Field::Content(text));
    }
    if let Some(props) = new_props.as_deref() {
        fields.push(db::Field::Props(props));
    }
    if fields.is_empty() {
        return None;
    }
    Some(db::lww_update_stmt(&target.id, &fields, None, stamp, stamp.ms / 1000))
}

/// The acting user's notes holding `from`, found by scanning their text.
fn candidates(ctx: &UserCtx, from: &str) -> Result<Vec<String>, NotesError> {
    let mut out = Vec::new();
    let mut after = String::new();
    loop {
        if crate::jobs::stopped() {
            return Err(NotesError::JobStopped);
        }
        let (sql, params) = scan_stmt(&ctx.user_id, &after);
        let rows = sql_query(sql, &params).map_err(|e| NotesError::internal("notes read", e))?;
        for r in &rows {
            let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("");
            if holds_tag(s(1), s(2), from) {
                out.push(s(0).to_string());
            }
        }
        match rows.last().and_then(|r| r.first()).and_then(|v| v.as_str()) {
            Some(last) if rows.len() as i64 == SCAN_PAGE => after = last.to_string(),
            _ => return Ok(out),
        }
    }
}

fn run(
    ctx: &UserCtx,
    from: &str,
    to: Option<&str>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<usize, NotesError> {
    let ids = candidates(ctx, from)?;
    let total = ids.len();
    progress(0, total);
    let mut changed = 0usize;
    for (i, batch) in ids.chunks(BATCH).enumerate() {
        if crate::jobs::stopped() {
            return Err(NotesError::JobStopped);
        }
        let now_ms = db::now_unix_ms() as i64;
        let mut stmts = Vec::new();
        let mut touched = Vec::new();
        for note_id in batch {
            let target = db::write_target(ctx, note_id)?;
            if !target.is_owner {
                continue;
            }
            let stamp = db::next_stamp(now_ms, &[target.content_ms, target.props_ms])?;
            if let Some(stmt) = rewrite_note_stmt(&target, from, to, &stamp) {
                stmts.push(stmt);
                touched.push(note_id.clone());
            }
        }
        if !stmts.is_empty() {
            run_transaction(&stmts).map_err(|e| NotesError::internal("tags write", e))?;
            for note_id in &touched {
                db::reindex_stored(note_id)?;
                crate::analysis::enqueue(note_id);
            }
            changed += touched.len();
        }
        progress((i * BATCH + batch.len()).min(total), total);
    }
    Ok(changed)
}

/// Job body: renames `from` to `to` in the acting user's notes; into an
/// existing tag this merges the two. Returns the notes changed.
pub fn rename(
    ctx: &UserCtx,
    from: &str,
    to: &str,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<usize, NotesError> {
    let from = validate(from)?;
    let to = validate(to)?;
    if from == to {
        return Ok(0);
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(NotesError::TagSame);
    }
    run(ctx, &from, Some(&to), progress)
}

/// Job body: removes `tag` from the acting user's notes (`#tag` becomes the
/// plain word). Returns the notes changed.
pub fn delete(ctx: &UserCtx, tag: &str, progress: &mut dyn FnMut(usize, usize)) -> Result<usize, NotesError> {
    let tag = validate(tag)?;
    run(ctx, &tag, None, progress)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    #[test]
    fn explicit_tags_rename_merge_and_drop() {
        let tags = vec!["dom".to_string(), "praca".into(), "praca/q1".into(), "pracownik".into()];
        assert_eq!(
            rewrite_explicit(&tags, "praca", Some("dom")),
            vec!["dom", "dom/q1", "pracownik"]
        );
        assert_eq!(rewrite_explicit(&tags, "praca", None), vec!["dom", "pracownik"]);
    }

    fn target(conn: &rusqlite::Connection, id: &str) -> db::WriteTarget {
        let ctx = UserCtx {
            user_id: "u1".into(),
            display_name: "u1".into(),
            group_ids: vec![],
        };
        db::parse_write_target(&testdb::rows(conn, &db::write_target_stmt(&ctx, id))[0])
    }

    /// Candidates are found in the text even with no index row; a rewrite
    /// changes text and explicit tags, each stamped newer than its stored
    /// stamp, and a stale rewrite loses to a newer write.
    #[test]
    fn rename_rewrites_owner_notes_by_key() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "mine", "u1", "T", "Plan #projekt i #projekt/q1 `#projekt`");
        testdb::insert_note(&conn, "props", "u1", "T", "bez tagu");
        testdb::insert_note(&conn, "plain", "u1", "T", "projekt bez krzyżyka");
        testdb::insert_note(&conn, "theirs", "u2", "T", "#projekt");
        conn.execute_batch(
            r#"UPDATE notes SET props_json = '{"tags":["projekt","dom"],"x":1}', content_ms = 5000,
                 props_ms = 7000 WHERE id = 'mine';
               UPDATE notes SET props_json = '{"tags":["projekt/a"]}' WHERE id = 'props';"#,
        )
        .unwrap();
        let found: Vec<String> = testdb::rows(&conn, &scan_stmt("u1", ""))
            .iter()
            .filter(|r| holds_tag(r[1].as_str().unwrap(), r[2].as_str().unwrap(), "projekt"))
            .map(|r| r[0].as_str().unwrap().to_string())
            .collect();
        assert_eq!(found, vec!["mine", "props"]);
        let t = target(&conn, "mine");
        let stamp = db::Stamp { ms: 7001, node: "n".into() };
        let stmt = rewrite_note_stmt(&t, "projekt", Some("praca"), &stamp).unwrap();
        testdb::exec(&conn, &stmt);
        let (content, props, cms, pms): (String, String, i64, i64) = conn
            .query_row(
                "SELECT content, props_json, content_ms, props_ms FROM notes WHERE id = 'mine'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(content, "Plan #praca i #praca/q1 `#projekt`");
        assert_eq!(props, r#"{"tags":["dom","praca"],"x":1}"#);
        assert_eq!((cms, pms), (7001, 7001));
        assert!(rewrite_note_stmt(&target(&conn, "mine"), "projekt", Some("praca"), &stamp).is_none());
        // A rewrite stamped older than the stored props changes nothing.
        let t = target(&conn, "props");
        let old = db::Stamp { ms: -1, node: "n".into() };
        testdb::exec(&conn, &rewrite_note_stmt(&t, "projekt", None, &old).unwrap());
        assert_eq!(
            testdb::strings(&conn, "SELECT props_json FROM notes WHERE id = 'props'"),
            vec![r#"{"tags":["projekt/a"]}"#]
        );
    }
}
