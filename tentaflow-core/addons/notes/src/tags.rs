// =============================================================================
// File: addons/notes/src/tags.rs
// Purpose: tag rename, merge and delete over the acting user's own notes
//          (owner decision D8). A rename into an existing tag is the merge.
//          Candidates come from a scan of the notes' own text and props, so
//          a note the node-local index does not cover yet is not missed.
//          Each note is rewritten by key: the explicit tags in props_json
//          stamped last-writer-wins, and `#old` in the text (outside code,
//          links and embeds, nested `#old/...` included) replaced in the
//          note's document against the text it was read from, so an edit
//          made meanwhile is never overwritten (the note is read again).
//          Runs as a job.
// Example: tags::rename(&ctx, "projekt", "praca", &mut |done, total| {})?;
// =============================================================================

use crate::errors::NotesError;
use tentaflow_addon_sdk::{
    collab_apply, log, sql_query, CollabApplyMode, CollabApplyStatus, CollabContent, SqlValue,
};

use crate::db::{self, run_transaction, UserCtx};
use crate::{index, markup};

/// Notes rewritten per transaction.
const BATCH: usize = 25;
/// Reads of a note whose text keeps changing (or is not materialized yet)
/// before the job leaves it as it is.
const TEXT_ATTEMPTS: usize = 3;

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
/// after `after` by id: (id, content, props_json, candidates), at most
/// [`SCAN_PAGE`] notes and [`index::INDEX_BATCH_BYTES`] of text past the first;
/// `candidates` counts the notes before the byte cut. The candidates come
/// from the notes themselves, not from the node-local tag index, which may
/// not cover a note yet. Pure - tested on SQLite.
pub fn scan_stmt(owner: &str, after: &str) -> (&'static str, Vec<SqlValue>) {
    (
        "WITH candidates AS MATERIALIZED ( \
           SELECT n.id, COALESCE(octet_length(v.content), 0) AS size \
             FROM notes n LEFT JOIN note_view v ON v.note_id=n.id \
            WHERE n.owner_user_id=? AND n.purged_at IS NULL AND n.id>? \
            ORDER BY n.id LIMIT ? \
         ), page AS ( \
           SELECT id, SUM(size) OVER (ORDER BY id ROWS UNBOUNDED PRECEDING) AS bytes, \
                  ROW_NUMBER() OVER (ORDER BY id) AS rn, COUNT(*) OVER () AS total \
             FROM candidates \
         ) \
         SELECT p.id, COALESCE(v.content, '') AS content, n.props_json, p.total \
           FROM page p JOIN notes n ON n.id=p.id LEFT JOIN note_view v ON v.note_id=p.id \
          WHERE p.rn=1 OR p.bytes<=? ORDER BY p.id",
        vec![
            SqlValue::String(owner.to_string()),
            SqlValue::String(after.to_string()),
            SqlValue::I64(SCAN_PAGE),
            SqlValue::I64(index::INDEX_BATCH_BYTES),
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

/// The stamped last-writer-wins update of a note's explicit tags, `None`
/// when they hold nothing to change. Pure - tested on SQLite.
pub fn rewrite_props_stmt(
    target: &db::WriteTarget,
    from: &str,
    to: Option<&str>,
    stamp: &db::Stamp,
) -> Option<(String, Vec<SqlValue>)> {
    let explicit = index::explicit_tags(&target.props_json);
    let new_explicit = rewrite_explicit(&explicit, from, to);
    if new_explicit == sorted(explicit) {
        return None;
    }
    let props = db::props_with_tags_of(&target.props_json, &new_explicit);
    Some(db::lww_update_stmt(
        &target.id,
        &[db::Field::Props(&props)],
        stamp,
        stamp.ms / 1000,
    ))
}

/// What became of the text of one note.
enum TextOutcome {
    /// Nothing to change, or replaced.
    Done(bool),
    /// Changed since it was read, or not materialized yet: read it again.
    Again,
}

/// Replaces the text of `target` with `#from` rewritten, against the text
/// it was read from.
fn rewrite_text(
    target: &db::WriteTarget,
    from: &str,
    to: Option<&str>,
) -> Result<TextOutcome, NotesError> {
    let Some(text) = markup::rewrite_tag(&target.content, from, to) else {
        return Ok(TextOutcome::Done(false));
    };
    let Some(base) = target.content_sha256 else {
        return Ok(TextOutcome::Again);
    };
    let out = collab_apply(
        &target.id,
        CollabContent::Markdown { text },
        CollabApplyMode::Replace,
        Some(base),
        None,
        None,
    )
    .map_err(|e| NotesError::internal("tag rewrite", format!("{e:?}")))?;
    Ok(match out.status {
        CollabApplyStatus::Stale => TextOutcome::Again,
        CollabApplyStatus::Applied => TextOutcome::Done(true),
        CollabApplyStatus::Unchanged => TextOutcome::Done(false),
    })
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
        let candidates = rows
            .first()
            .and_then(|r| r.get(3))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        match rows.last().and_then(|r| r.first()).and_then(|v| v.as_str()) {
            Some(last) if candidates == SCAN_PAGE || (rows.len() as i64) < candidates => {
                after = last.to_string()
            }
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
    let mut skipped = 0usize;
    for (i, batch) in ids.chunks(BATCH).enumerate() {
        if crate::jobs::stopped() {
            return Err(NotesError::JobStopped);
        }
        let now_ms = db::now_unix_ms() as i64;
        let mut stmts = Vec::new();
        let mut touched = Vec::new();
        for note_id in batch {
            let mut target = db::write_target(ctx, note_id)?;
            if !target.is_owner {
                continue;
            }
            let stamp = db::next_stamp(now_ms, &[target.props_ms])?;
            let props = rewrite_props_stmt(&target, from, to, &stamp);
            let feed_seq = target.feed_seq;
            let mut text_changed = None;
            for attempt in 0..TEXT_ATTEMPTS {
                if attempt > 0 {
                    target = db::write_target(ctx, note_id)?;
                }
                if let TextOutcome::Done(c) = rewrite_text(&target, from, to)? {
                    text_changed = Some(c);
                    break;
                }
            }
            if text_changed.is_none() {
                skipped += 1;
            }
            if props.is_some() || text_changed == Some(true) {
                touched.push(note_id.clone());
            }
            if let Some(update) = props {
                stmts.push(db::props_guard_stmt(note_id, feed_seq));
                stmts.push(update);
            }
        }
        if !stmts.is_empty() {
            run_transaction(&stmts).map_err(|e| NotesError::internal("tags write", e))?;
        }
        for note_id in &touched {
            // The text's own index follows its materialization; the
            // explicit tags are indexed here.
            db::reindex(note_id)?;
        }
        changed += touched.len();
        progress((i * BATCH + batch.len()).min(total), total);
    }
    if skipped > 0 {
        log::warn(&format!(
            "notes: tag rewrite left {skipped} note text(s) changing under it"
        ));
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
pub fn delete(
    ctx: &UserCtx,
    tag: &str,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<usize, NotesError> {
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
        let tags = vec![
            "dom".to_string(),
            "praca".into(),
            "praca/q1".into(),
            "pracownik".into(),
        ];
        assert_eq!(
            rewrite_explicit(&tags, "praca", Some("dom")),
            vec!["dom", "dom/q1", "pracownik"]
        );
        assert_eq!(
            rewrite_explicit(&tags, "praca", None),
            vec!["dom", "pracownik"]
        );
    }

    fn target(conn: &rusqlite::Connection, id: &str) -> db::WriteTarget {
        let ctx = UserCtx {
            user_id: "u1".into(),
            display_name: "u1".into(),
            group_ids: vec![],
            project_ids: Vec::new(),
        };
        db::parse_write_target(&testdb::rows(conn, &db::write_target_stmt(&ctx, id))[0])
    }

    /// Candidates are found in the materialized text even with no index
    /// row; the explicit tags are rewritten stamped newer than the stored
    /// stamp, and a stale rewrite loses to a newer write.
    #[test]
    fn rename_finds_owner_notes_and_rewrites_props_by_key() {
        let conn = testdb::migrated();
        testdb::insert_note(
            &conn,
            "mine",
            "u1",
            "T",
            "Plan #projekt i #projekt/q1 `#projekt`",
        );
        testdb::insert_note(&conn, "props", "u1", "T", "bez tagu");
        testdb::insert_note(&conn, "plain", "u1", "T", "projekt bez krzyżyka");
        testdb::insert_note(&conn, "theirs", "u2", "T", "#projekt");
        conn.execute_batch(
            r#"UPDATE notes SET props_json = '{"tags":["projekt","dom"],"x":1}',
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
        assert_eq!(
            markup::rewrite_tag(&t.content, "projekt", Some("praca")).as_deref(),
            Some("Plan #praca i #praca/q1 `#projekt`")
        );
        let stamp = db::Stamp {
            ms: 7001,
            node: "n".into(),
        };
        testdb::exec(
            &conn,
            &rewrite_props_stmt(&t, "projekt", Some("praca"), &stamp).unwrap(),
        );
        let (props, pms): (String, i64) = conn
            .query_row(
                "SELECT props_json, props_ms FROM notes WHERE id = 'mine'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(props, r#"{"tags":["dom","praca"],"x":1}"#);
        assert_eq!(pms, 7001);
        assert!(
            rewrite_props_stmt(&target(&conn, "mine"), "projekt", Some("praca"), &stamp).is_none()
        );
        // A rewrite stamped older than the stored props changes nothing.
        let t = target(&conn, "props");
        let old = db::Stamp {
            ms: -1,
            node: "n".into(),
        };
        testdb::exec(
            &conn,
            &rewrite_props_stmt(&t, "projekt", None, &old).unwrap(),
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT props_json FROM notes WHERE id = 'props'"),
            vec![r#"{"tags":["projekt/a"]}"#]
        );
    }
}
