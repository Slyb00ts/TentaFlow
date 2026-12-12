// =============================================================================
// File: addons/notes/src/index.rs
// Purpose: the node-local index derived from a note's text: its tags
//          (explicit from props_json + `#tag` in the content), its wiki-links
//          and its folded title. A save writes it in the same transaction as
//          the note; the service tick derives it for every note changed by
//          anything else (replicated writes, notes from before N3), walking
//          the change clock from the 'indexed' mark in batches. Every write
//          names its rows by the note key (DELETE + INSERT), so a re-run is
//          harmless.
// Example: let stmts = index::index_stmts(&id, &index::derive(title, body, &explicit));
// =============================================================================

use tentaflow_addon_sdk::{log, sql_query, SqlValue};

use crate::feed;
use crate::markup::{self, WikiLink};

/// Notes indexed per service tick.
pub const INDEX_BATCH: usize = 200;

/// Derived rows of one note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derived {
    pub tags: Vec<String>,
    pub links: Vec<WikiLink>,
    pub title_norm: String,
}

/// Explicit tags kept in `props_json.tags`. Malformed JSON yields none.
pub fn explicit_tags(props_json: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(props_json)
        .ok()
        .and_then(|v| v.get("tags").cloned())
        .and_then(|t| t.as_array().cloned())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str().and_then(markup::normalize_tag))
                .collect()
        })
        .unwrap_or_default()
}

/// Tags, links and title form of a note. Pure - unit-tested.
pub fn derive(title: &str, content: &str, explicit: &[String]) -> Derived {
    let parsed = markup::parse(content);
    let mut tags: Vec<String> = explicit
        .iter()
        .filter_map(|t| markup::normalize_tag(t))
        .chain(parsed.tags)
        .collect();
    tags.sort();
    tags.dedup();
    tags.truncate(markup::MAX_TAGS);
    Derived {
        tags,
        links: parsed.links,
        title_norm: markup::norm_title(title),
    }
}

/// Statements replacing the derived rows of `note_id`. Pure - tested on
/// SQLite.
pub fn index_stmts(note_id: &str, d: &Derived) -> Vec<(String, Vec<SqlValue>)> {
    let id = || SqlValue::String(note_id.to_string());
    let mut out: Vec<(String, Vec<SqlValue>)> = Vec::with_capacity(d.tags.len() + d.links.len() + 3);
    out.push(("DELETE FROM note_tags WHERE note_id = ?".into(), vec![id()]));
    for tag in &d.tags {
        out.push((
            "INSERT OR IGNORE INTO note_tags (note_id, tag) VALUES (?, ?)".into(),
            vec![id(), SqlValue::String(tag.clone())],
        ));
    }
    out.push((
        "DELETE FROM note_wikilinks WHERE src_note_id = ?".into(),
        vec![id()],
    ));
    for (ord, link) in d.links.iter().enumerate() {
        out.push((
            "INSERT INTO note_wikilinks \
             (src_note_id, ord, target_norm, target_title, anchor, label) \
             VALUES (?, ?, ?, ?, ?, ?)"
                .into(),
            vec![
                id(),
                SqlValue::I64(ord as i64),
                SqlValue::String(markup::norm_title(&link.target)),
                SqlValue::String(link.target.clone()),
                link.anchor
                    .clone()
                    .map(SqlValue::String)
                    .unwrap_or(SqlValue::Null),
                link.label
                    .clone()
                    .map(SqlValue::String)
                    .unwrap_or(SqlValue::Null),
            ],
        ));
    }
    out.push((
        "INSERT INTO note_title_norms (note_id, title_norm) VALUES (?, ?) \
         ON CONFLICT(note_id) DO UPDATE SET title_norm = excluded.title_norm"
            .into(),
        vec![id(), SqlValue::String(d.title_norm.clone())],
    ));
    // Word search sees the tags; a live note's FTS row is rewritten only
    // when they changed.
    let tags = SqlValue::String(d.tags.join(" "));
    out.push((
        "UPDATE note_fts SET tags = ? \
         WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = ?) AND tags IS NOT ?"
            .into(),
        vec![tags.clone(), id(), tags],
    ));
    out
}

/// Notes changed after `mark` in clock order, with the clock read in the
/// same statement (one snapshot): (clock, id, title, content, props_json,
/// purged_at, feed_seq). A clock with no changed note gives one row of NULL
/// note columns. Pure - tested on SQLite.
pub fn pending_stmt(mark: i64, limit: usize) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT c.seq, n.id, n.title, n.content, n.props_json, n.purged_at, n.feed_seq \
         FROM note_feed_clock c LEFT JOIN notes n ON n.feed_seq > ? \
         WHERE c.id = 1 ORDER BY n.feed_seq LIMIT ?",
        vec![SqlValue::I64(mark), SqlValue::I64(limit as i64)],
    )
}

/// Statements indexing the batch read by [`pending_stmt`] and the mark the
/// batch reaches. Purged notes have no derived rows (their trigger dropped
/// them) and are only passed. Pure - tested on SQLite.
pub fn batch_stmts(
    rows: &[tentaflow_addon_sdk::SqlRow],
    limit: usize,
) -> (Vec<(String, Vec<SqlValue>)>, Option<i64>) {
    let Some(clock) = rows.first().and_then(|r| r.first()).and_then(|v| v.as_i64()) else {
        return (Vec::new(), None);
    };
    let notes: Vec<&tentaflow_addon_sdk::SqlRow> = rows
        .iter()
        .filter(|r| r.get(1).and_then(|v| v.as_str()).is_some())
        .collect();
    let mut stmts = Vec::new();
    for r in &notes {
        let purged = r.get(5).and_then(|v| v.as_i64()).is_some();
        if purged {
            continue;
        }
        let id = r.get(1).and_then(|v| v.as_str()).unwrap_or("");
        let title = r.get(2).and_then(|v| v.as_str()).unwrap_or("");
        let content = r.get(3).and_then(|v| v.as_str()).unwrap_or("");
        let props = r.get(4).and_then(|v| v.as_str()).unwrap_or("{}");
        stmts.extend(index_stmts(
            id,
            &derive(title, content, &explicit_tags(props)),
        ));
    }
    let reached = if notes.len() >= limit {
        notes
            .last()
            .and_then(|r| r.get(6))
            .and_then(|v| v.as_i64())
            .unwrap_or(clock)
    } else {
        clock
    };
    (stmts, Some(reached))
}

/// Service tick: indexes one batch of changed notes and moves the mark.
pub fn run_batch() {
    let marks = match feed::read_marks() {
        Ok(m) => m,
        Err(e) => {
            log::warn(&format!("notes: index marks read failed: {}", e.log_text()));
            return;
        }
    };
    let (sql, params) = pending_stmt(marks.indexed, INDEX_BATCH);
    let rows = match sql_query(sql, &params) {
        Ok(rows) => rows,
        Err(e) => {
            log::warn(&format!("notes: index batch read failed: {e}"));
            return;
        }
    };
    let (mut stmts, reached) = batch_stmts(&rows, INDEX_BATCH);
    let Some(reached) = reached.filter(|r| *r > marks.indexed) else {
        return;
    };
    stmts.push(feed::mark_stmt(feed::MARK_INDEXED, reached));
    if let Err(e) = crate::db::run_transaction(&stmts) {
        log::warn(&format!("notes: index batch write failed: {}", e.log_text()));
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    #[test]
    fn derive_unions_explicit_and_text_tags() {
        let d = derive(
            "  Plan  Łódź ",
            "#Praca i [[Budżet#Q1|b]] oraz `#kod`",
            &["Projekt".to_string(), "praca".to_string(), "2027".to_string()],
        );
        assert_eq!(d.tags, vec!["praca", "projekt"]);
        assert_eq!(d.title_norm, "plan lodz");
        assert_eq!(d.links.len(), 1);
        assert_eq!(d.links[0].target, "Budżet");
    }

    #[test]
    fn explicit_tags_read_props_json() {
        assert_eq!(
            explicit_tags(r##"{"tags":["A","b",3,"#c"]}"##),
            vec!["a", "b", "c"]
        );
        assert!(explicit_tags("{}").is_empty());
        assert!(explicit_tags("not json").is_empty());
    }

    /// A re-run replaces, never duplicates; the FTS tags column follows the
    /// index through the note_tags triggers.
    #[test]
    fn index_stmts_replace_rows_and_feed_fts_tags() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n1", "u1", "Tytuł", "treść");
        let d = derive("Tytuł", "#alfa [[Cel]] [[Drugi|x]]", &["beta".into()]);
        testdb::exec_all(&conn, &index_stmts("n1", &d));
        testdb::exec_all(&conn, &index_stmts("n1", &d));
        assert_eq!(
            testdb::strings(&conn, "SELECT tag FROM note_tags ORDER BY tag"),
            vec!["alfa", "beta"]
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT target_norm FROM note_wikilinks ORDER BY ord"),
            vec!["cel", "drugi"]
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT title_norm FROM note_title_norms"),
            vec!["tytul"]
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT tags FROM note_fts"),
            vec!["alfa beta"]
        );
        let d2 = derive("Inny", "bez tagów", &[]);
        testdb::exec_all(&conn, &index_stmts("n1", &d2));
        assert_eq!(testdb::strings(&conn, "SELECT tags FROM note_fts"), vec![""]);
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_wikilinks"),
            0
        );
    }

    /// The tick walks the clock in batches; a short batch reaches the clock,
    /// a full one stops at its last row.
    #[test]
    fn batches_walk_the_clock() {
        let conn = testdb::migrated();
        for i in 0..5 {
            testdb::insert_note(&conn, &format!("n{i}"), "u1", "", &format!("#t{i}x"));
        }
        let clock = testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock");
        let rows = testdb::rows(&conn, &pending_stmt(0, 3));
        let (stmts, reached) = batch_stmts(&rows, 3);
        let third = testdb::scalar_i64(&conn, "SELECT feed_seq FROM notes WHERE id = 'n2'");
        assert_eq!(reached, Some(third));
        testdb::exec_all(&conn, &stmts);
        let rows = testdb::rows(&conn, &pending_stmt(third, 3));
        let (stmts, reached) = batch_stmts(&rows, 3);
        assert_eq!(reached, Some(clock));
        testdb::exec_all(&conn, &stmts);
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_tags"),
            5
        );
        let rows = testdb::rows(&conn, &pending_stmt(clock, 3));
        let (stmts, reached) = batch_stmts(&rows, 3);
        assert!(stmts.is_empty());
        assert_eq!(reached, Some(clock));
    }
}
