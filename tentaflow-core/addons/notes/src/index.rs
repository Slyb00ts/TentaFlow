// =============================================================================
// File: addons/notes/src/index.rs
// Purpose: the node-local index derived from a note's text: its tags
//          (explicit from props_json + `#tag` in the content), its wiki-links
//          and its folded title. The text is the materialized document in
//          note_view, written from Core's materialization (view_stmt). A save
//          writes the index in the same transaction as the note; the service
//          tick derives it for every note changed by anything else
//          (replicated writes, materializations, notes from before N3),
//          walking the change clock of notes and note_view from the
//          'indexed' mark in batches. Every write names its rows by the note
//          key (DELETE + INSERT), so a re-run is harmless.
// Example: let stmts = index::index_stmts(&id, &index::derive(title, body, &explicit));
// =============================================================================

use std::collections::HashMap;

use tentaflow_addon_sdk::{
    log, sql_query, CollabMaterializeInput, CollabMaterialized, Hash32, SqlValue,
};

use crate::errors::NotesError;
use crate::feed;
use crate::markup::{self, WikiLink};

/// Notes indexed per service tick.
pub const INDEX_BATCH: usize = 200;
/// Text bytes one index batch reads at most; a larger note is read alone.
pub const INDEX_BATCH_BYTES: i64 = 8 * 1024 * 1024;
/// Name of the notes document store (`[[collab_store]] name`).
pub const COLLAB_STORE: &str = "notes";
/// The `[[file_store]]` of note attachments (manifest).
pub const ATTACHMENTS_STORE: &str = "attachments";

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
    let mut out: Vec<(String, Vec<SqlValue>)> =
        Vec::with_capacity(d.tags.len() + d.links.len() + 3);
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

/// Writes one materialized document of Core's `on_collab_materialize` into
/// note_view (node-local). An older materialization than the stored one
/// changes nothing; the view's triggers keep the word-search index and the
/// change clock. `edited_ms` is the newest update the document holds, so a
/// note's "last changed" is the edit, not the moment this node materialized
/// it; it is read beforehand ([`edited_stmt`]), since a write to a local
/// table may not read a replicated one. Pure - tested on SQLite.
pub fn view_stmt(doc: &CollabMaterialized, edited_ms: i64) -> (&'static str, Vec<SqlValue>) {
    (
        "INSERT INTO note_view (note_id, title, content, content_state, content_sha256, \
           word_count, schema_version, materialized_ms, edited_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(note_id) DO UPDATE SET title = excluded.title, content = excluded.content, \
           content_state = excluded.content_state, content_sha256 = excluded.content_sha256, \
           word_count = excluded.word_count, schema_version = excluded.schema_version, \
           materialized_ms = excluded.materialized_ms, edited_ms = excluded.edited_ms \
         WHERE excluded.materialized_ms >= note_view.materialized_ms",
        vec![
            SqlValue::String(doc.doc_id.clone()),
            SqlValue::String(doc.title.clone()),
            SqlValue::String(doc.markdown.clone()),
            SqlValue::Bytes(doc.state_vector.clone()),
            SqlValue::Bytes(doc.content_sha256.as_bytes().to_vec()),
            SqlValue::I64(i64::from(doc.word_count)),
            SqlValue::I64(i64::from(doc.schema)),
            SqlValue::I64(doc.materialized_ms),
            SqlValue::I64(edited_ms),
        ],
    )
}

/// (note_id, created_at of the newest update) of `ids`. Pure - tested on
/// SQLite.
pub fn edited_stmt(ids: &[&str]) -> (String, Vec<SqlValue>) {
    (
        format!(
            "SELECT note_id, MAX(created_at) FROM note_updates WHERE note_id IN ({}) GROUP BY note_id",
            crate::db::placeholders(ids.len())
        ),
        ids.iter().map(|id| SqlValue::String(id.to_string())).collect(),
    )
}

fn id_i64_map(rows: &[tentaflow_addon_sdk::SqlRow]) -> HashMap<String, i64> {
    rows.iter()
        .filter_map(|r| Some((r.first()?.as_str()?.to_string(), r.get(1)?.as_i64()?)))
        .collect()
}

/// The view of a note created by a write without a client, until Core
/// materializes its document: the text as given (the materialization
/// replaces it with the canonical form). Never over a materialized view.
/// Pure - tested on SQLite.
pub fn provisional_view_stmt(note_id: &str, title: &str, content: &str) -> (String, Vec<SqlValue>) {
    (
        "UPDATE note_view SET title = ?, content = ? WHERE note_id = ? AND content_state IS NULL"
            .into(),
        vec![
            SqlValue::String(title.to_string()),
            SqlValue::String(content.to_string()),
            SqlValue::String(note_id.to_string()),
        ],
    )
}

/// What this node's view held for a document before a materialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorView {
    pub title: String,
    /// The text of a legacy view; a materialized one is compared by digest,
    /// so a large note is not read back whole.
    pub content: String,
    /// Digest of a materialized view's text.
    pub sha256: Option<Hash32>,
    /// The view holds no text.
    pub empty: bool,
    /// Never materialized: the text still came from the legacy columns.
    pub legacy: bool,
}

impl PriorView {
    /// Reads a row of [`prior_views_stmt`] past its note id.
    pub fn from_row(r: &tentaflow_addon_sdk::SqlRow) -> Self {
        let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
        Self {
            title: s(1),
            content: s(2),
            legacy: r.get(3).and_then(|v| v.as_i64()) == Some(1),
            sha256: crate::db::digest_of(r.get(4)),
            empty: r.get(5).and_then(|v| v.as_i64()) == Some(1),
        }
    }

    fn differs(&self, doc: &CollabMaterialized) -> bool {
        self.title != doc.title
            || if self.legacy {
                self.content != doc.markdown
            } else {
                self.sha256 != Some(doc.content_sha256)
            }
    }
}

/// Prior views of `ids`: (note_id, title, legacy text, legacy, digest,
/// empty). Pure - tested on SQLite.
pub fn prior_views_stmt(ids: &[&str]) -> (String, Vec<SqlValue>) {
    (
        format!(
            "SELECT note_id, title, CASE WHEN content_state IS NULL THEN content ELSE '' END, \
                    content_state IS NULL, content_sha256, content = '' FROM note_view \
             WHERE note_id IN ({})",
            crate::db::placeholders(ids.len())
        ),
        ids.iter()
            .map(|id| SqlValue::String(id.to_string()))
            .collect(),
    )
}

/// Statements a materialization batch adds beside the views. A title change
/// keeps the former title as an alias while wiki-links of other notes still
/// name it (J20); `linked` holds the (target_norm, src_note_id) pairs of the
/// former titles. A changed text queues the note for analysis, owned by
/// `node` and keyed by the merged content, except when a note whose view
/// still holds its text from before N4 is materialized from its backfilled
/// update alone (`edited` false): that only normalizes the markdown, and
/// re-analysing every note on every node after the upgrade would cost a
/// model call per note; a real edit of such a note is analysed. Both are
/// written only on the node Core names `authored_here` (it wrote the newest
/// update row): the tables replicate, and every node writing them would
/// queue one analysis per node. Pure - unit-tested.
pub fn materialize_side_stmts(
    docs: &[CollabMaterialized],
    prior: &HashMap<String, PriorView>,
    linked: &[(String, String)],
    now: i64,
    node: &str,
) -> Vec<(String, Vec<SqlValue>)> {
    let mut out = Vec::new();
    for doc in docs.iter().filter(|d| d.authored_here) {
        let Some(before) = prior.get(&doc.doc_id) else {
            // No view: the note is unknown here or purged.
            continue;
        };
        let old_norm = markup::norm_title(&before.title);
        if !old_norm.is_empty()
            && old_norm != markup::norm_title(&doc.title)
            && linked
                .iter()
                .any(|(norm, src)| *norm == old_norm && *src != doc.doc_id)
        {
            out.push((
                "INSERT OR IGNORE INTO note_title_aliases (note_id, title_norm, created_at) \
                 VALUES (?, ?, ?)"
                    .into(),
                vec![
                    SqlValue::String(doc.doc_id.clone()),
                    SqlValue::String(old_norm),
                    SqlValue::I64(now),
                ],
            ));
        }
        let changed = before.differs(doc);
        let fresh = before.title.is_empty() && before.empty;
        if changed && (!before.legacy || fresh || doc.edited) {
            let job = crate::analysis::content_job(&doc.content_sha256.0, &doc.title);
            let (sql, params) = crate::analysis::enqueue_stmt(&doc.doc_id, now, node, &job);
            out.push((sql.to_string(), params));
        }
    }
    out
}

/// Export `on_collab_materialize`: stores the documents Core materialized,
/// with the former-title aliases and analysis requests they cause, in one
/// transaction. Tags, wiki-links and the title norm follow from the clock.
/// An error makes Core deliver the batch again; the write is idempotent.
pub fn store_materialized(input: &CollabMaterializeInput) -> Result<(), NotesError> {
    if input.store != COLLAB_STORE {
        return Err(NotesError::internal("collab store", &input.store));
    }
    if input.docs.is_empty() {
        return Ok(());
    }
    let ids: Vec<&str> = input.docs.iter().map(|d| d.doc_id.as_str()).collect();
    let (sql, params) = prior_views_stmt(&ids);
    let prior: HashMap<String, PriorView> = sql_query(&sql, &params)
        .map_err(|e| NotesError::internal("view read", e))?
        .iter()
        .filter_map(|r| Some((r.first()?.as_str()?.to_string(), PriorView::from_row(r))))
        .collect();
    let renamed: Vec<String> = input
        .docs
        .iter()
        .filter_map(|d| {
            let old = markup::norm_title(&prior.get(&d.doc_id)?.title);
            (!old.is_empty() && old != markup::norm_title(&d.title)).then_some(old)
        })
        .collect();
    let linked: Vec<(String, String)> = if renamed.is_empty() {
        Vec::new()
    } else {
        sql_query(
            &format!(
                "SELECT target_norm, src_note_id FROM note_wikilinks WHERE target_norm IN ({})",
                crate::db::placeholders(renamed.len())
            ),
            &renamed
                .iter()
                .map(|n| SqlValue::String(n.clone()))
                .collect::<Vec<_>>(),
        )
        .map_err(|e| NotesError::internal("links read", e))?
        .iter()
        .filter_map(|r| {
            Some((
                r.first()?.as_str()?.to_string(),
                r.get(1)?.as_str()?.to_string(),
            ))
        })
        .collect()
    };
    let (sql, params) = edited_stmt(&ids);
    let edited =
        id_i64_map(&sql_query(&sql, &params).map_err(|e| NotesError::internal("updates read", e))?);
    let mut stmts: Vec<(String, Vec<SqlValue>)> = input
        .docs
        .iter()
        .map(|doc| {
            let (sql, params) = view_stmt(doc, edited.get(&doc.doc_id).copied().unwrap_or(0));
            (sql.to_string(), params)
        })
        .collect();
    stmts.extend(materialize_side_stmts(
        &input.docs,
        &prior,
        &linked,
        crate::db::now_unix(),
        &crate::node::node_id()?,
    ));
    crate::db::run_transaction(&stmts)
}

/// Notes whose row or materialized text changed after `mark`, in clock
/// order of the later of the two changes, with the clock read in the same
/// statement (one snapshot): (clock, id, title, content, props_json,
/// purged_at, seq, candidates). At most `limit` notes and, past the first,
/// [`INDEX_BATCH_BYTES`] of text; `candidates` counts the notes before the
/// byte cut. A clock with no changed note gives one row of NULL note
/// columns. Both clock columns are found through their own index. Pure -
/// tested on SQLite.
pub fn pending_stmt(mark: i64, limit: usize) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT seq, id, title, content, props_json, purged_at, s, total FROM ( \
           SELECT *, SUM(COALESCE(LENGTH(CAST(content AS BLOB)), 0)) \
                       OVER (ORDER BY s, id ROWS UNBOUNDED PRECEDING) AS bytes, \
                  ROW_NUMBER() OVER (ORDER BY s, id) AS rn, COUNT(*) OVER () AS total \
           FROM ( \
             SELECT c.seq AS seq, n.id AS id, v.title AS title, v.content AS content, \
                    n.props_json AS props_json, n.purged_at AS purged_at, \
                    MAX(n.feed_seq, COALESCE(v.feed_seq, 0)) AS s \
             FROM note_feed_clock c \
             LEFT JOIN notes n ON n.id IN (SELECT id FROM notes WHERE feed_seq > ? \
                                           UNION SELECT note_id FROM note_view WHERE feed_seq > ?) \
             LEFT JOIN note_view v ON v.note_id = n.id \
             WHERE c.id = 1 ORDER BY s, id LIMIT ?)) \
         WHERE rn = 1 OR bytes <= ? ORDER BY s, id",
        vec![
            SqlValue::I64(mark),
            SqlValue::I64(mark),
            SqlValue::I64(limit as i64),
            SqlValue::I64(INDEX_BATCH_BYTES),
        ],
    )
}

/// One wiki-link as `note_wikilinks` stores it: target norm, target title,
/// anchor, label.
pub type LinkRow = (String, String, Option<String>, Option<String>);

/// The wiki-links of each note of a batch, in their order.
pub type BatchLinks = Vec<(String, Vec<LinkRow>)>;

/// Statements indexing the batch read by [`pending_stmt`], the mark the
/// batch reaches and the wiki-links each indexed note gets. Purged notes
/// have no derived rows (their trigger dropped them) and are only passed.
/// Pure - tested on SQLite.
pub fn batch_stmts(
    rows: &[tentaflow_addon_sdk::SqlRow],
    limit: usize,
) -> (Vec<(String, Vec<SqlValue>)>, Option<i64>, BatchLinks) {
    let Some(clock) = rows
        .first()
        .and_then(|r| r.first())
        .and_then(|v| v.as_i64())
    else {
        return (Vec::new(), None, Vec::new());
    };
    let notes: Vec<&tentaflow_addon_sdk::SqlRow> = rows
        .iter()
        .filter(|r| r.get(1).and_then(|v| v.as_str()).is_some())
        .collect();
    let mut stmts = Vec::new();
    let mut links = Vec::new();
    for r in &notes {
        let purged = r.get(5).and_then(|v| v.as_i64()).is_some();
        if purged {
            continue;
        }
        let id = r.get(1).and_then(|v| v.as_str()).unwrap_or("");
        let title = r.get(2).and_then(|v| v.as_str()).unwrap_or("");
        let content = r.get(3).and_then(|v| v.as_str()).unwrap_or("");
        let props = r.get(4).and_then(|v| v.as_str()).unwrap_or("{}");
        let derived = derive(title, content, &explicit_tags(props));
        stmts.extend(index_stmts(id, &derived));
        links.push((
            id.to_string(),
            derived
                .links
                .iter()
                .map(|l| {
                    (
                        markup::norm_title(&l.target),
                        l.target.clone(),
                        l.anchor.clone(),
                        l.label.clone(),
                    )
                })
                .collect(),
        ));
    }
    // Cut by the note count or by the byte cap: the mark stops at the last
    // note read, the rest comes in the next batch.
    let candidates = rows
        .first()
        .and_then(|r| r.get(7))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let reached = if notes.len() >= limit || (rows.len() as i64) < candidates {
        notes
            .last()
            .and_then(|r| r.get(6))
            .and_then(|v| v.as_i64())
            .unwrap_or(clock)
    } else {
        clock
    };
    (stmts, Some(reached), links)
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
    let (mut stmts, reached, links) = batch_stmts(&rows, INDEX_BATCH);
    let Some(reached) = reached.filter(|r| *r > marks.indexed) else {
        return;
    };
    // Read before the batch replaces them: whose links change is whose open
    // panels get them now.
    let before = match stored_links(&links) {
        Ok(rows) => rows,
        Err(e) => {
            log::warn(&format!("notes: index links read failed: {}", e.log_text()));
            return;
        }
    };
    stmts.push(feed::mark_stmt(feed::MARK_INDEXED, reached));
    if let Err(e) = crate::db::run_transaction(&stmts) {
        log::warn(&format!(
            "notes: index batch write failed: {}",
            e.log_text()
        ));
        return;
    }
    crate::ui_links::push_outgoing(&links_changed(&links, &before));
}

/// Statement reading the stored wiki-links of `note_ids` ([`LinkRow`]
/// columns after the note id), in their order. Pure - tested on SQLite.
fn stored_links_stmt(note_ids: &[&str]) -> (String, Vec<SqlValue>) {
    (
        format!(
            "SELECT src_note_id, target_norm, target_title, anchor, label FROM note_wikilinks \
             WHERE src_note_id IN ({}) ORDER BY src_note_id, ord",
            vec!["?"; note_ids.len()].join(", ")
        ),
        note_ids
            .iter()
            .map(|id| SqlValue::String((*id).to_string()))
            .collect(),
    )
}

fn stored_links(links: &BatchLinks) -> Result<Vec<tentaflow_addon_sdk::SqlRow>, NotesError> {
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = links.iter().map(|(id, _)| id.as_str()).collect();
    let (sql, params) = stored_links_stmt(&ids);
    sql_query(&sql, &params).map_err(|e| NotesError::internal("links read", e))
}

/// Notes of the batch whose wiki-links differ from the rows of
/// [`stored_links_stmt`]. Pure - unit-tested.
pub fn links_changed(links: &BatchLinks, before: &[tentaflow_addon_sdk::SqlRow]) -> Vec<String> {
    let text = |r: &tentaflow_addon_sdk::SqlRow, i: usize| {
        r.get(i).and_then(|v| v.as_str()).map(str::to_string)
    };
    links
        .iter()
        .filter(|(id, now)| {
            let stored: Vec<LinkRow> = before
                .iter()
                .filter(|r| r.first().and_then(|v| v.as_str()) == Some(id.as_str()))
                .map(|r| {
                    (
                        text(r, 1).unwrap_or_default(),
                        text(r, 2).unwrap_or_default(),
                        text(r, 3),
                        text(r, 4),
                    )
                })
                .collect();
            &stored != now
        })
        .map(|(id, _)| id.clone())
        .collect()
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
            &[
                "Projekt".to_string(),
                "praca".to_string(),
                "2027".to_string(),
            ],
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
        assert_eq!(
            testdb::strings(&conn, "SELECT tags FROM note_fts"),
            vec![""]
        );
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
        let (stmts, reached, _) = batch_stmts(&rows, 3);
        let third = testdb::scalar_i64(
            &conn,
            "SELECT MAX(n.feed_seq, v.feed_seq) FROM notes n JOIN note_view v ON v.note_id = n.id \
             WHERE n.id = 'n2'",
        );
        assert_eq!(reached, Some(third));
        testdb::exec_all(&conn, &stmts);
        let rows = testdb::rows(&conn, &pending_stmt(third, 3));
        let (stmts, reached, _) = batch_stmts(&rows, 3);
        assert_eq!(reached, Some(clock));
        testdb::exec_all(&conn, &stmts);
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_tags"),
            5
        );
        let rows = testdb::rows(&conn, &pending_stmt(clock, 3));
        let (stmts, reached, _) = batch_stmts(&rows, 3);
        assert!(stmts.is_empty());
        assert_eq!(reached, Some(clock));
    }

    fn materialized(id: &str, title: &str, md: &str, ms: i64) -> CollabMaterialized {
        let mut sha = [0u8; 32];
        for (i, b) in md.bytes().enumerate() {
            sha[i % 32] ^= b;
        }
        CollabMaterialized {
            doc_id: id.into(),
            title: title.into(),
            markdown: md.into(),
            state_vector: vec![1],
            content_sha256: tentaflow_addon_sdk::Hash32::from_bytes(sha),
            word_count: 1,
            schema: 1,
            materialized_ms: ms,
            authored_here: true,
            edited: true,
        }
    }

    fn prior(conn: &rusqlite::Connection, ids: &[&str]) -> HashMap<String, PriorView> {
        testdb::rows(conn, &prior_views_stmt(ids))
            .iter()
            .map(|r| (r[0].as_str().unwrap().to_string(), PriorView::from_row(r)))
            .collect()
    }

    /// A materialization keeps a renamed note's former title while other
    /// notes link to it (J20), queues an edited note for analysis (on the
    /// authoring node only) but not the first materialization of a note
    /// from before N4, never goes
    /// back to an older materialization, and dates the note by its newest
    /// update.
    #[test]
    fn materialization_keeps_linked_titles_and_queues_edits() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "plan", "u1", "Plan", "stary");
        testdb::insert_note(&conn, "old", "u1", "Stara", "tekst");
        testdb::insert_note(&conn, "src", "u1", "Inna", "patrz [[Plan]]");
        let derived = derive("Inna", "patrz [[Plan]]", &[]);
        testdb::exec_all(&conn, &index_stmts("src", &derived));
        conn.execute_batch(
            "INSERT INTO note_updates (id, note_id, kind, data, author_user_id, node_id, created_at) \
             VALUES ('u1', 'plan', 1, x'00', 'u1', 'a', 5000), ('u2', 'plan', 1, x'00', 'u1', 'a', 9000);",
        )
        .unwrap();

        // First materialization from the backfilled update alone: the
        // legacy text, normalized, is no edit. A real first edit of a note
        // from before N4 is analysed.
        let backfill = |d: CollabMaterialized| CollabMaterialized { edited: false, ..d };
        let first = [
            backfill(materialized("plan", "Plan", "stary", 10)),
            backfill(materialized("old", "Stara", "tekst\n", 10)),
        ];
        let side =
            materialize_side_stmts(&first, &prior(&conn, &["plan", "old"]), &[], 1, "node-a");
        assert!(side.is_empty(), "{side:?}");
        let edit = [materialized("old", "Stara", "tekst zmieniony\n", 10)];
        assert_eq!(
            materialize_side_stmts(&edit, &prior(&conn, &["old"]), &[], 1, "node-a").len(),
            1
        );
        let edited = id_i64_map(&testdb::rows(&conn, &edited_stmt(&["plan", "old"])));
        for d in &first {
            testdb::exec(
                &conn,
                &view_stmt(d, edited.get(&d.doc_id).copied().unwrap_or(0)),
            );
        }
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                "SELECT edited_ms FROM note_view WHERE note_id = 'plan'"
            ),
            9000
        );

        // A rename of a linked title and an edit: written only on the node
        // that wrote the newest update, never once per node.
        let next = [materialized("plan", "Plan 2027", "nowy", 20)];
        let linked = vec![("plan".to_string(), "src".to_string())];
        let elsewhere = [CollabMaterialized {
            authored_here: false,
            ..next[0].clone()
        }];
        assert!(
            materialize_side_stmts(&elsewhere, &prior(&conn, &["plan"]), &linked, 1, "node-a")
                .is_empty()
        );
        let side = materialize_side_stmts(&next, &prior(&conn, &["plan"]), &linked, 1, "node-a");
        testdb::exec_all(&conn, &side);
        assert_eq!(
            testdb::strings(&conn, "SELECT title_norm FROM note_title_aliases"),
            vec!["plan"]
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT note_id || '/' || owner_node || '/' || substr(job, 1, 2) FROM analysis_queue"),
            vec!["plan/node-a/c:"]
        );
        // The same content queued again (another materialization of it)
        // does not reset the run; other merged content under the same
        // newest row (a late update of another node) does.
        conn.execute("UPDATE analysis_queue SET attempts = 2", [])
            .unwrap();
        testdb::exec_all(&conn, &side);
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT attempts FROM analysis_queue"),
            2
        );
        let merged = [materialized("plan", "Plan 2027", "nowy i scalony", 20)];
        testdb::exec_all(
            &conn,
            &materialize_side_stmts(&merged, &prior(&conn, &["plan"]), &[], 1, "node-a"),
        );
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT attempts FROM analysis_queue"),
            0
        );

        // An older materialization arriving late changes nothing.
        testdb::exec(&conn, &view_stmt(&next[0], 9000));
        testdb::exec(
            &conn,
            &view_stmt(&materialized("plan", "Plan", "stary", 15), 9000),
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT title FROM note_view WHERE note_id = 'plan'"),
            vec!["Plan 2027"]
        );
    }
}
