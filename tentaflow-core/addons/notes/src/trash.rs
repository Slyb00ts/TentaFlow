// =============================================================================
// File: addons/notes/src/trash.rs
// Purpose: the Notes trash. `deleted_at` marks a trashed note (also for
//          notes deleted before N3) and is a last-writer-wins field, so a
//          trash and a restore made on two nodes end the same everywhere.
//          Only the owner trashes, restores or purges. A purge is a request
//          row (note_purges) naming the trash event it empties; a trigger
//          turns the note into a tombstone on every node whatever arrived
//          before, so a restore made concurrently with a purge loses
//          everywhere and all nodes agree. The tombstone keeps the row (a
//          late replicated UPDATE still finds it) with every stamp at its
//          maximum, so no later write brings text back. The service tick
//          purges notes trashed longer than 30 days, on the node that
//          trashed them only.
// Example: trash::move_to_trash(&ctx, &[note_id])?;  trash::restore(&ctx, &ids)?;
// =============================================================================

use crate::errors::NotesError;
use std::collections::BTreeSet;

use tentaflow_addon_sdk::{log, sql_query, SqlRow, SqlValue};

use crate::db::{
    lww_update_stmt, next_stamp, now_unix, now_unix_ms, run_transaction, write_target, Field,
    Stamp, UserCtx,
};

/// Days a trashed note is kept, in seconds.
pub const RETENTION_SECS: i64 = 30 * 86_400;
/// Notes the service tick purges at most per tick.
pub const RETENTION_BATCH: usize = 32;
/// Notes purged per transaction when the trash is emptied.
const EMPTY_BATCH: usize = 50;

/// Statements trashing one note at `deleted_at` (seconds): the stamped mark
/// plus a queued analysis run, which sees the mark and drops the note's
/// vectors. Pure - tested on SQLite.
pub fn trash_stmts(note_id: &str, deleted_at: i64, stamp: &Stamp) -> Vec<(String, Vec<SqlValue>)> {
    let job = crate::analysis::stamp_job(stamp);
    let (q, qp) = crate::analysis::enqueue_stmt(note_id, deleted_at, &stamp.node, &job);
    vec![
        lww_update_stmt(
            note_id,
            &[Field::Trash(Some(deleted_at))],
            stamp,
            deleted_at,
        ),
        (q.to_string(), qp),
    ]
}

/// Statements restoring one note; the queued analysis indexes it again. A
/// tombstone's stamp is the maximum, so a restore never revives it. Pure -
/// tested on SQLite.
pub fn restore_stmts(note_id: &str, stamp: &Stamp) -> Vec<(String, Vec<SqlValue>)> {
    let now = stamp.ms / 1000;
    let job = crate::analysis::stamp_job(stamp);
    let (q, qp) = crate::analysis::enqueue_stmt(note_id, now, &stamp.node, &job);
    vec![
        lww_update_stmt(note_id, &[Field::Trash(None)], stamp, now),
        (q.to_string(), qp),
    ]
}

/// Statements purging the note trashed at `deleted_at`. The request row is
/// an INSERT OR IGNORE (never an UPDATE that may match nothing on a
/// replica); the trigger applies it unconditionally. Node-local derived rows
/// go with the tombstone through its trigger. Pure - tested on SQLite.
pub fn purge_stmts(note_id: &str, deleted_at: i64, purged_at: i64) -> Vec<(String, Vec<SqlValue>)> {
    // Every node computes the same purge (same job); its cleanup is anyone's.
    let job = format!("p:{deleted_at}:{purged_at}");
    let (q, qp) = crate::analysis::enqueue_stmt(note_id, purged_at, "", &job);
    vec![
        (
            "INSERT OR IGNORE INTO note_purges (note_id, deleted_at, purged_at) VALUES (?, ?, ?)"
                .into(),
            vec![
                SqlValue::String(note_id.to_string()),
                SqlValue::I64(deleted_at),
                SqlValue::I64(purged_at),
            ],
        ),
        (q.to_string(), qp),
    ]
}

/// Closes the open editors of notes that left the live set.
fn revoke<'a>(note_ids: impl Iterator<Item = &'a String>) {
    for note_id in note_ids {
        crate::access::revoke_all(note_id);
    }
}

/// Related-list panels showing these notes changed.
fn bump_links(note_ids: &[String]) {
    let mut touched: Vec<String> = note_ids.to_vec();
    for note_id in note_ids {
        touched.extend(crate::links::neighbours(note_id));
    }
    crate::links::bump(&touched);
}

fn unique(note_ids: &[String]) -> Vec<String> {
    note_ids
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Moves the acting user's notes to the trash. Only the owner may (another
/// writer must not take the note from everyone).
pub fn move_to_trash(ctx: &UserCtx, note_ids: &[String]) -> Result<Vec<String>, NotesError> {
    let ids = unique(note_ids);
    let now_ms = now_unix_ms() as i64;
    let mut stmts = Vec::new();
    let mut done = Vec::new();
    for note_id in &ids {
        let t = write_target(ctx, note_id)?;
        if !t.is_owner {
            return Err(NotesError::OwnerTrash);
        }
        if t.trashed {
            continue;
        }
        let stamp = next_stamp(now_ms, &[t.trash_ms])?;
        stmts.extend(trash_stmts(note_id, stamp.ms / 1000, &stamp));
        done.push(note_id.clone());
    }
    if stmts.is_empty() {
        return Ok(done);
    }
    run_transaction(&stmts).map_err(|e| NotesError::internal("trash", e))?;
    // A trashed note is read-only: open write handles must not keep going.
    revoke(done.iter());
    bump_links(&done);
    Ok(done)
}

/// Restores the acting user's trashed notes, with the trashed folders on the
/// way to where each note was.
pub fn restore(ctx: &UserCtx, note_ids: &[String]) -> Result<Vec<String>, NotesError> {
    let ids = unique(note_ids);
    let now_ms = now_unix_ms() as i64;
    let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
    let mut folders: BTreeSet<String> = BTreeSet::new();
    let mut done = Vec::new();
    for note_id in &ids {
        // A purged note is reported as missing by write_target.
        let t = write_target(ctx, note_id)?;
        if !t.is_owner {
            return Err(NotesError::OwnerRestore);
        }
        if !t.trashed {
            continue;
        }
        stmts.extend(restore_stmts(note_id, &next_stamp(now_ms, &[t.trash_ms])?));
        if let Some(f) = t.folder_id {
            folders.insert(f);
        }
        done.push(note_id.clone());
    }
    let mut chain: Vec<(String, Vec<SqlValue>)> = Vec::new();
    let folder_stamp = if folders.is_empty() {
        None
    } else {
        Some(crate::folders::owner_stamp(&ctx.user_id)?)
    };
    for f in &folders {
        let Some(stamp) = folder_stamp.as_ref() else {
            break;
        };
        for stmt in crate::folders::restore_chain_stmts(&ctx.user_id, f, stamp)? {
            // Two notes of one folder share its chain; a statement twice in
            // one transaction would collide in the replication capture.
            if !chain.iter().any(|c| c.0 == stmt.0 && c.1 == stmt.1) {
                chain.push(stmt);
            }
        }
    }
    stmts.extend(chain);
    if stmts.is_empty() {
        return Ok(done);
    }
    run_transaction(&stmts).map_err(|e| NotesError::internal("restore", e))?;
    bump_links(&done);
    Ok(done)
}

/// Purges the acting user's trashed notes for good: the trash event this
/// node sees for each of them.
pub fn purge(ctx: &UserCtx, note_ids: &[String]) -> Result<Vec<String>, NotesError> {
    let ids = unique(note_ids);
    let now = now_unix();
    let mut stmts = Vec::new();
    let mut done = Vec::new();
    for note_id in &ids {
        let t = write_target(ctx, note_id)?;
        if !t.is_owner {
            return Err(NotesError::OwnerPurge);
        }
        let Some(deleted_at) = t.deleted_at else {
            return Err(NotesError::PurgeNotTrashed);
        };
        stmts.extend(purge_stmts(note_id, deleted_at, now));
        done.push(note_id.clone());
    }
    if stmts.is_empty() {
        return Ok(done);
    }
    run_transaction(&stmts).map_err(|e| NotesError::internal("purge", e))?;
    revoke(done.iter());
    Ok(done)
}

/// (id, deleted_at) of rows read by the trash queries.
fn trashed_rows(rows: &[SqlRow]) -> Vec<(String, i64)> {
    rows.iter()
        .filter_map(|r| Some((r.first()?.as_str()?.to_string(), r.get(1)?.as_i64()?)))
        .collect()
}

/// Job body: purges every note in the acting user's trash, in batches. Each
/// request names the trash event read here; a note restored meanwhile on
/// another node is purged anyway, the same on every node.
pub fn empty_trash(
    ctx: &UserCtx,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<usize, NotesError> {
    let notes = trashed_rows(
        &sql_query(
            "SELECT id, deleted_at FROM notes WHERE owner_user_id = ? AND deleted_at IS NOT NULL \
             AND purged_at IS NULL ORDER BY id",
            &[SqlValue::String(ctx.user_id.clone())],
        )
        .map_err(|e| NotesError::internal("trash read", e))?,
    );
    let total = notes.len();
    progress(0, total);
    let now = now_unix();
    for (i, batch) in notes.chunks(EMPTY_BATCH).enumerate() {
        if crate::jobs::stopped() {
            return Err(NotesError::JobStopped);
        }
        let stmts: Vec<(String, Vec<SqlValue>)> = batch
            .iter()
            .flat_map(|(id, deleted_at)| purge_stmts(id, *deleted_at, now))
            .collect();
        run_transaction(&stmts).map_err(|e| NotesError::internal("empty trash", e))?;
        revoke(batch.iter().map(|(id, _)| id));
        progress((i * EMPTY_BATCH + batch.len()).min(total), total);
    }
    Ok(total)
}

/// Notes trashed before `cutoff` by node `node`, not purged, oldest first.
/// Notes trashed before N3 carry no node; every node may purge those, with
/// the same request (see [`retention_stmts`]). Pure - tested on SQLite.
pub fn retention_stmt(cutoff: i64, node: &str, limit: usize) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT id, deleted_at FROM notes WHERE deleted_at IS NOT NULL AND purged_at IS NULL \
         AND deleted_at < ? AND (trash_by = ? OR trash_by = '') ORDER BY deleted_at, id LIMIT ?",
        vec![
            SqlValue::I64(cutoff),
            SqlValue::String(node.to_string()),
            SqlValue::I64(limit as i64),
        ],
    )
}

/// Purge requests of a retention batch. `purged_at` is the end of the
/// retention, not this node's clock: two nodes purging the same note write
/// the same request. Pure - tested on SQLite.
pub fn retention_stmts(rows: &[SqlRow]) -> Vec<(String, Vec<SqlValue>)> {
    trashed_rows(rows)
        .into_iter()
        .flat_map(|(id, deleted_at)| purge_stmts(&id, deleted_at, deleted_at + RETENTION_SECS))
        .collect()
}

/// Service tick: purges one batch of expired trash this node is in charge
/// of.
pub fn retention_batch() {
    let node = match crate::node::node_id() {
        Ok(n) => n,
        Err(e) => {
            log::warn(&format!(
                "notes: trash retention without node id: {}",
                e.log_text()
            ));
            return;
        }
    };
    let (sql, params) = retention_stmt(now_unix() - RETENTION_SECS, &node, RETENTION_BATCH);
    let rows = match sql_query(sql, &params) {
        Ok(rows) => rows,
        Err(e) => {
            log::warn(&format!("notes: trash retention read failed: {e}"));
            return;
        }
    };
    let stmts = retention_stmts(&rows);
    if stmts.is_empty() {
        return;
    }
    match run_transaction(&stmts) {
        Ok(()) => revoke(trashed_rows(&rows).iter().map(|(id, _)| id)),
        Err(e) => log::warn(&format!(
            "notes: trash retention purge failed: {}",
            e.log_text()
        )),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;
    use rusqlite::Connection;

    fn st(ms: i64, node: &str) -> Stamp {
        Stamp {
            ms,
            node: node.into(),
        }
    }

    fn state(conn: &Connection, id: &str) -> (Option<i64>, Option<i64>, String) {
        conn.query_row(
            "SELECT deleted_at, purged_at, content FROM notes WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    /// The tombstone keeps the row, drops text, shares and every derived
    /// row, and no later write - replicated, stale, new, or a restore -
    /// restores text.
    #[test]
    fn purge_leaves_a_tombstone_that_later_writes_cannot_refill() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n1", "u1", "Łódź", "Tajne #tag [[Cel]]");
        let d = crate::index::derive("Łódź", "Tajne #tag [[Cel]]", &[]);
        testdb::exec_all(&conn, &crate::index::index_stmts("n1", &d));
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('n1', 'user', 'u2', 'read', 'u1', 1);
             INSERT INTO note_title_aliases (note_id, title_norm, created_at) VALUES ('n1', 'stary', 1);",
        )
        .unwrap();
        testdb::exec_all(&conn, &trash_stmts("n1", 100, &st(100_000, "a")));
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_fts"),
            0
        );
        // Restoring brings word search back.
        testdb::exec_all(&conn, &restore_stmts("n1", &st(101_000, "a")));
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_fts"),
            1
        );
        testdb::exec_all(&conn, &trash_stmts("n1", 102, &st(102_000, "a")));
        testdb::exec_all(&conn, &purge_stmts("n1", 102, 200));
        let (title, content, purged): (String, String, i64) = conn
            .query_row(
                "SELECT title, content, purged_at FROM notes WHERE id = 'n1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((title.as_str(), content.as_str(), purged), ("", "", 200));
        for table in [
            "note_shares",
            "note_tags",
            "note_wikilinks",
            "note_title_norms",
            "note_title_aliases",
            "note_fts",
            "note_fts_keys",
        ] {
            assert_eq!(
                testdb::scalar_i64(&conn, &format!("SELECT COUNT(*) FROM {table}")),
                0,
                "{table}"
            );
        }
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                "SELECT COUNT(*) FROM analysis_queue WHERE note_id = 'n1'"
            ),
            1
        );
        // A replicated save or restore stamped far in the future still
        // matches the row (no ordering gap) and changes nothing.
        let late = st(i64::MAX - 1, "zzz");
        let save = crate::db::lww_update_stmt(
            "n1",
            &[Field::Props("{}"), Field::Pinned(true)],
            &late,
            300,
        );
        assert_eq!(testdb::exec(&conn, &save), 1);
        testdb::exec_all(&conn, &restore_stmts("n1", &late));
        assert_eq!(state(&conn, "n1"), (Some(102), Some(200), String::new()));
        // Each trash and the purge's share delete tell the reader; the owner
        // learns only of the purge.
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT subject_type || ':' || subject_id FROM note_feed_removals ORDER BY seq"
            ),
            vec!["user:u2", "user:u2", "user:u2", "owner:u1"]
        );
    }

    /// An attachment of a purged note stays a tombstone dated by the purge
    /// whichever arrives first: Core's revive (an UPDATE clearing
    /// `deleted_at`) before or after the purge request.
    #[test]
    fn a_purged_notes_attachment_is_never_revived() {
        const REVIVE: &str =
            "UPDATE attachments SET deleted_at = NULL, created_at = 50 WHERE id = 'f1'";
        let deleted = |conn: &Connection| -> Option<i64> {
            conn.query_row(
                "SELECT deleted_at FROM attachments WHERE id = 'f1'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        for revive_first in [false, true] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n1", "u1", "T", "x");
            conn.execute_batch(
                "INSERT INTO attachments (id, note_id, sha256, size, mime, mode, origin_node_id,
                   author_user_id, created_at, deleted_at) VALUES ('f1', 'n1', 'aa', 1, 'image/png', 0,
                   'a', 'u1', 1, 5);",
            )
            .unwrap();
            testdb::exec_all(&conn, &trash_stmts("n1", 10, &st(10_000, "a")));
            if revive_first {
                conn.execute_batch(REVIVE).unwrap();
            }
            testdb::exec_all(&conn, &purge_stmts("n1", 10, 17));
            if !revive_first {
                assert_eq!(
                    deleted(&conn),
                    Some(5),
                    "an earlier tombstone keeps its date"
                );
                conn.execute_batch(REVIVE).unwrap();
            }
            assert_eq!(deleted(&conn), Some(17), "revive_first = {revive_first}");
        }
    }

    fn row(conn: &Connection, id: &str) -> Vec<String> {
        testdb::strings(
            conn,
            &format!(
                "SELECT quote(title) || quote(content) || quote(deleted_at) || quote(purged_at) || \
                 trash_ms || trash_by || title_ms || title_by FROM notes WHERE id = '{id}'"
            ),
        )
    }

    /// A purge and a restore of the same trash event made concurrently on
    /// two nodes: the purge wins on both, whichever arrives first, and both
    /// end with the same bytes. A request arriving before the note itself
    /// applies when the note arrives; two requests give the same tombstone
    /// in either order.
    #[test]
    fn purge_beats_a_concurrent_restore_in_every_order() {
        let trash = trash_stmts("n", 10, &st(10_000, "a"));
        let restore = restore_stmts("n", &st(20_000, "b"));
        let purge = purge_stmts("n", 10, 99);
        let mut ends = Vec::new();
        for order in [[&restore, &purge], [&purge, &restore]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "T", "tekst");
            testdb::exec_all(&conn, &trash);
            for stmts in order {
                for stmt in stmts.iter() {
                    assert_eq!(testdb::exec(&conn, stmt), 1, "no ordering gap");
                }
            }
            assert_eq!(state(&conn, "n"), (Some(10), Some(99), String::new()));
            ends.push(row(&conn, "n"));
        }
        assert_eq!(ends[0], ends[1]);

        let mut ends = Vec::new();
        for order in [
            [purge_stmts("m", 10, 99), purge_stmts("m", 30, 50)],
            [purge_stmts("m", 30, 50), purge_stmts("m", 10, 99)],
        ] {
            let conn = testdb::migrated();
            for stmts in &order {
                testdb::exec_all(&conn, stmts);
            }
            testdb::insert_note(&conn, "m", "u1", "T", "tekst");
            conn.execute_batch(
                "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
                   VALUES ('m', 'user', 'u2', 'read', 'u1', 1);",
            )
            .unwrap();
            assert_eq!(state(&conn, "m"), (Some(10), Some(50), String::new()));
            assert_eq!(
                testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_shares"),
                0,
                "late shares go too"
            );
            ends.push(row(&conn, "m"));
        }
        assert_eq!(ends[0], ends[1]);
    }

    /// Trash and restore made concurrently on two nodes end the same on
    /// both, whatever order each receives them in.
    #[test]
    fn trash_and_restore_converge() {
        let trash = trash_stmts("n", 50, &st(50_000, "a"));
        let restore = restore_stmts("n", &st(50_000, "b"));
        let mut ends = Vec::new();
        for order in [[&trash, &restore], [&restore, &trash]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "T", "x");
            testdb::exec_all(&conn, &trash_stmts("n", 5, &st(5_000, "a")));
            for stmts in order {
                testdb::exec_all(&conn, stmts);
            }
            ends.push(state(&conn, "n"));
        }
        assert_eq!(ends[0], ends[1]);
        assert_eq!(
            ends[0].0, None,
            "node b wins the tie of the same millisecond"
        );
    }

    #[test]
    fn retention_runs_on_the_trashing_node_with_a_deterministic_stamp() {
        let conn = testdb::migrated();
        for (id, deleted, node) in [
            ("old", Some(1_000), "me"),
            ("theirs", Some(1_000), "other"),
            ("fresh", Some(5_000_000), "me"),
            ("live", None, "me"),
        ] {
            testdb::insert_note(&conn, id, "u1", "T", "x");
            if let Some(d) = deleted {
                testdb::exec_all(&conn, &trash_stmts(id, d, &st(d * 1000, node)));
            }
        }
        let rows = testdb::rows(&conn, &retention_stmt(4_000_000, "me", 10));
        assert_eq!(rows.len(), 1);
        testdb::exec_all(&conn, &retention_stmts(&rows));
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT purged_at FROM notes WHERE id = 'old'"),
            1_000 + RETENTION_SECS
        );
        assert!(testdb::rows(&conn, &retention_stmt(4_000_000, "me", 10)).is_empty());
        assert_eq!(
            testdb::rows(&conn, &retention_stmt(4_000_000, "other", 10)).len(),
            1
        );
    }

    /// A note deleted before N3 sits in the trash with 30 days counted from
    /// the fixed date written in 006, and any node may purge it.
    #[test]
    fn notes_deleted_before_n3_land_in_the_trash() {
        let conn = Connection::open_in_memory().unwrap();
        testdb::migrate(&conn, None, Some("006"));
        conn.execute_batch(
            "INSERT INTO notes (id, org_id, owner_user_id, created_at, updated_at, deleted_at) VALUES
               ('a', 'o', 'u1', 1, 1, 1000), ('b', 'o', 'u1', 1, 1, 1900000000);",
        )
        .unwrap();
        testdb::migrate(&conn, Some("006"), None);
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT id || ':' || deleted_at FROM notes ORDER BY id"
            ),
            vec!["a:1796860800", "b:1900000000"]
        );
        // The tick passes `now - RETENTION_SECS` as the cutoff.
        let cutoff_at = |now: i64| retention_stmt(now - RETENTION_SECS, "any", 10);
        assert!(testdb::rows(&conn, &cutoff_at(1796860800 + RETENTION_SECS - 1)).is_empty());
        assert_eq!(
            testdb::rows(&conn, &cutoff_at(1796860800 + RETENTION_SECS + 1)).len(),
            1
        );
    }
}
