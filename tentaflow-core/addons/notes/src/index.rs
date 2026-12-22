// =============================================================================
// File: addons/notes/src/index.rs
// Purpose: the node-local index derived from a note's text: its tags
//          (explicit from props_json + `#tag` in the content), its wiki-links
//          and its folded title. The text is the materialized document in
//          note_view. Its local feed position covers title, body and explicit
//          tags. Collection-only events need no new Markdown parse. The
//          service tick replaces derived rows and advances its cursor in one
//          transaction, conditional on the source view still being current.
// Example: let stmts = index::index_stmts(&id, &index::derive(title, body, &explicit), None);
// =============================================================================

use std::collections::HashMap;

use tentaflow_addon_sdk::{
    log, sql_query, AbiError, CollabMaterializeInput, CollabMaterialized, SqlValue,
};

use crate::errors::NotesError;
use crate::feed;
use crate::markup::{self, WikiLink};

/// Notes indexed per service tick.
pub const INDEX_BATCH: usize = 200;
/// Opening a room and persisting a keystroke use the same SQLite writer.
/// Keep a single note atomic even when its link list exceeds this budget.
const INDEX_COMMIT_STATEMENTS: usize = 128;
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
pub fn index_stmts(
    note_id: &str,
    d: &Derived,
    view_seq: Option<i64>,
) -> Vec<(String, Vec<SqlValue>)> {
    use sha2::{Digest, Sha256};
    let mut targets = std::collections::BTreeSet::new();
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
        let target = markup::norm_title(&link.target);
        targets.insert(target.clone());
        out.push((
            "INSERT INTO note_wikilinks \
             (src_note_id, ord, target_norm, target_title, anchor, label) \
             VALUES (?, ?, ?, ?, ?, ?)"
                .into(),
            vec![
                id(),
                SqlValue::I64(ord as i64),
                SqlValue::String(target),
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
    // Title changes already have a feed revision. The graph also consumes
    // tags and distinct wiki targets, which may materialize a tick later.
    let digest = if d.tags.is_empty() && targets.is_empty() {
        SqlValue::Null
    } else {
        let metadata = serde_json::json!([d.tags, targets]).to_string();
        SqlValue::Bytes(Sha256::digest(metadata.as_bytes()).to_vec())
    };
    // A missing source violates title_norm's NOT NULL constraint and rolls
    // back all derived rows and the mark. A provisional view is written in
    // this transaction and must not overwrite an already materialized one.
    out.push((
        "INSERT INTO note_title_norms (note_id, title_norm, knowledge_digest) \
         VALUES (?1,(SELECT ?2 FROM note_view WHERE note_id=?1 \
            AND (feed_seq=?4 OR (?4 IS NULL AND content_state IS NULL))),?3) \
         ON CONFLICT(note_id) DO UPDATE SET title_norm=excluded.title_norm, \
         knowledge_digest=excluded.knowledge_digest"
            .into(),
        vec![
            id(),
            SqlValue::String(d.title_norm.clone()),
            digest,
            view_seq.map_or(SqlValue::Null, SqlValue::I64),
        ],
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
/// it. Both freshness fields belong to the same snapshot as the text.
pub fn view_stmt(doc: &CollabMaterialized) -> (&'static str, Vec<SqlValue>) {
    (
        "INSERT INTO note_view (note_id, title, content, content_state, content_sha256, \
           word_count, schema_version, materialized_ms, edited_ms, update_count) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(note_id) DO UPDATE SET title = excluded.title, content = excluded.content, \
           content_state = excluded.content_state, content_sha256 = excluded.content_sha256, \
           word_count = excluded.word_count, schema_version = excluded.schema_version, \
           materialized_ms = excluded.materialized_ms, edited_ms = excluded.edited_ms, \
           update_count = excluded.update_count \
         WHERE (excluded.update_count, excluded.materialized_ms) >= (note_view.update_count, note_view.materialized_ms)",
        vec![
            SqlValue::String(doc.doc_id.clone()),
            SqlValue::String(doc.title.clone()),
            SqlValue::String(doc.markdown.clone()),
            SqlValue::Bytes(doc.state_vector.clone()),
            SqlValue::Bytes(doc.content_sha256.as_bytes().to_vec()),
            SqlValue::I64(i64::from(doc.word_count)),
            SqlValue::I64(i64::from(doc.schema)),
            SqlValue::I64(doc.materialized_ms),
            SqlValue::I64(doc.edited_ms),
            SqlValue::I64(doc.update_count as i64),
        ],
    )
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

/// The former title is needed to preserve links after a rename. Fetching
/// the previous body here would copy a full document on each materialization.
fn prior_views_stmt(docs: &[CollabMaterialized]) -> (String, Vec<SqlValue>) {
    let rows = vec!["(?,?,?)"; docs.len()].join(",");
    (
        format!(
            "WITH incoming(id, updates, ms) AS (VALUES {rows})
             SELECT v.note_id, v.title, n.feed_seq FROM note_view v
             JOIN incoming i ON i.id=v.note_id JOIN notes n ON n.id=v.note_id
             WHERE n.purged_at IS NULL AND (i.updates, i.ms) >= (v.update_count, v.materialized_ms)"
        ),
        docs.iter()
            .flat_map(|d| {
                [
                    SqlValue::String(d.doc_id.clone()),
                    SqlValue::I64(d.update_count as i64),
                    SqlValue::I64(d.materialized_ms),
                ]
            })
            .collect(),
    )
}

struct PriorView {
    title: String,
    feed_seq: i64,
}

fn prior_views(rows: &[tentaflow_addon_sdk::SqlRow]) -> HashMap<String, PriorView> {
    rows.iter()
        .filter_map(|row| {
            let id = row.first()?.as_str()?.to_owned();
            let title = row.get(1)?.as_str()?.to_owned();
            let feed_seq = row.get(2)?.as_i64()?;
            Some((id, PriorView { title, feed_seq }))
        })
        .collect()
}

/// Statements a materialization batch adds beside the views. A title change
/// keeps the former title as an alias while wiki-links of other notes still
/// name it (J20); `linked` holds the (target_norm, src_note_id) pairs of the
/// former titles. Only the authoring node emits a replicated alias.
fn materialize_side_stmts(
    docs: &[CollabMaterialized],
    prior: &HashMap<String, PriorView>,
    linked: &[(String, String)],
    now: i64,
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
            // The view may have advanced since the read. The local statement
            // checks its version, while the guard trigger checks the note's
            // replicated revision. A single write cannot read both scopes.
            out.push((
                "INSERT OR REPLACE INTO note_props_guard(id,note_id,feed_seq)
                 VALUES(1,?1,(SELECT ?5 FROM note_view
                  WHERE note_id=?1 AND update_count=?2 AND materialized_ms=?3 AND title=?4))"
                    .into(),
                vec![
                    SqlValue::String(doc.doc_id.clone()),
                    SqlValue::I64(doc.update_count as i64),
                    SqlValue::I64(doc.materialized_ms),
                    SqlValue::String(doc.title.clone()),
                    SqlValue::I64(before.feed_seq),
                ],
            ));
            out.push(alias_stmt(&doc.doc_id, old_norm, now));
        }
    }
    out
}

pub(crate) fn alias_stmt(id: &str, title_norm: String, now: i64) -> (String, Vec<SqlValue>) {
    (
        "INSERT OR IGNORE INTO note_title_aliases (note_id, title_norm, created_at) \
         VALUES (?, ?, ?)"
            .into(),
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(title_norm),
            SqlValue::I64(now),
        ],
    )
}

/// Export `on_collab_materialize`: stores the documents Core materialized,
/// with the former-title aliases they cause, in one
/// transaction. Tags, wiki-links and the title norm follow from the clock.
/// An error makes Core deliver the batch again; the write is idempotent.
pub fn store_materialized(input: &CollabMaterializeInput) -> Result<(), NotesError> {
    if input.store != COLLAB_STORE {
        return Err(NotesError::internal("collab store", &input.store));
    }
    if input.docs.is_empty() {
        return Ok(());
    }
    let (sql, params) = prior_views_stmt(&input.docs);
    let prior =
        prior_views(&sql_query(&sql, &params).map_err(|e| NotesError::internal("view read", e))?);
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
    let mut stmts: Vec<(String, Vec<SqlValue>)> = input
        .docs
        .iter()
        .map(|doc| {
            let (sql, params) = view_stmt(doc);
            (sql.to_string(), params)
        })
        .collect();
    stmts.extend(materialize_side_stmts(
        &input.docs,
        &prior,
        &linked,
        crate::db::now_unix(),
    ));
    crate::db::run_transaction(&stmts)
}

/// View changes after `mark`, including explicit tag edits. Pins, folders
/// and grants advance the collection independently. Read the clock and
/// index inputs in one snapshot: (reached, id, title, content, props_json,
/// purged_at, view_seq). At most `limit` notes and, past the first,
/// [`INDEX_BATCH_BYTES`] of text. Each row carries the clock through
/// which a transaction may commit. Only the last row of a short read can
/// advance through unrelated changes beyond the note's own position.
pub fn pending_stmt(mark: i64, limit: usize) -> (&'static str, Vec<SqlValue>) {
    (
        // Window functions may spill their inputs to temporary storage.
        // Carry only sizes and keys through them, even for a large backlog.
        "WITH candidates AS MATERIALIZED ( \
           SELECT c.seq, v.note_id AS id, v.feed_seq AS s, \
                  COALESCE(octet_length(v.content), 0) AS size \
             FROM note_feed_clock c \
             LEFT JOIN note_view v ON v.feed_seq > ?1 \
            WHERE c.id=1 ORDER BY v.feed_seq LIMIT ?2 \
         ), page AS ( \
           SELECT seq, s, id, SUM(size) OVER (ORDER BY s, id ROWS UNBOUNDED PRECEDING) AS bytes, \
                  ROW_NUMBER() OVER (ORDER BY s, id) AS rn, COUNT(*) OVER () AS total \
             FROM candidates \
         ) \
         SELECT CASE WHEN p.rn=p.total AND p.total<?2 THEN p.seq ELSE COALESCE(p.s,p.seq) END, \
                p.id, v.title, v.content, n.props_json, n.purged_at, p.s \
           FROM page p LEFT JOIN notes n ON n.id=p.id LEFT JOIN note_view v ON v.note_id=p.id \
          WHERE p.rn=1 OR p.bytes<=?3 ORDER BY p.s,p.id",
        vec![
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

/// Consume a prefix of one pending read, including any purged notes whose
/// rows were already dropped by the purge trigger.
pub fn batch_stmts(
    rows: &mut &[tentaflow_addon_sdk::SqlRow],
) -> (Vec<(String, Vec<SqlValue>)>, Option<i64>, BatchLinks) {
    let mut stmts = Vec::new();
    let mut links = Vec::new();
    let mut reached = None;
    while let Some((r, remaining)) = rows.split_first() {
        *rows = remaining;
        reached = r.first().and_then(|v| v.as_i64());
        let Some(id) = r.get(1).and_then(|v| v.as_str()) else {
            continue;
        };
        if r.get(5).and_then(|v| v.as_i64()).is_some() {
            continue;
        }
        let title = r.get(2).and_then(|v| v.as_str()).unwrap_or("");
        let content = r.get(3).and_then(|v| v.as_str()).unwrap_or("");
        let props = r.get(4).and_then(|v| v.as_str()).unwrap_or("{}");
        let derived = derive(title, content, &explicit_tags(props));
        stmts.extend(index_stmts(id, &derived, r.get(6).and_then(|v| v.as_i64())));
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
        if stmts.len() >= INDEX_COMMIT_STATEMENTS {
            break;
        }
    }
    (stmts, reached, links)
}

/// Refresh the fan-out snapshot only when this batch moved the index mark.
pub fn run_batch(indexed: i64) -> Result<bool, AbiError> {
    let (sql, params) = pending_stmt(indexed, INDEX_BATCH);
    let rows = sql_query(sql, &params)?;
    let mut remaining = rows.as_slice();
    let mut mark = indexed;
    while !remaining.is_empty() {
        let (mut stmts, reached, links) = batch_stmts(&mut remaining);
        let Some(reached) = reached.filter(|r| *r > mark) else {
            break;
        };
        // Whose links change must be determined before they are replaced.
        let before = match stored_links(&links) {
            Ok(rows) => rows,
            Err(e) => {
                log::warn(&format!("notes: index links read failed: {}", e.log_text()));
                break;
            }
        };
        stmts.push(feed::mark_stmt(feed::MARK_INDEXED, reached));
        if let Err(e) = crate::db::run_transaction(&stmts) {
            log::warn(&format!(
                "notes: index batch write failed: {}",
                e.log_text()
            ));
            break;
        }
        mark = reached;
        crate::ui_links::push_outgoing(&links_changed(&links, &before));
    }
    Ok(mark > indexed)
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
        testdb::exec_all(&conn, &index_stmts("n1", &d, None));
        testdb::exec_all(&conn, &index_stmts("n1", &d, None));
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
        testdb::exec_all(&conn, &index_stmts("n1", &d2, None));
        assert_eq!(
            testdb::strings(&conn, "SELECT tags FROM note_fts"),
            vec![""]
        );
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_wikilinks"),
            0
        );
    }

    #[test]
    fn old_document_embeds_reindex_once_across_a_batch_boundary() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        testdb::migrate(&conn, None, Some("020"));
        for (id, body) in [
            ("a", "![[First]]"),
            ("b", "![[Second#Part|link]]"),
            ("c", "[[Ordinary]]"),
        ] {
            testdb::insert_note(&conn, id, "me", id, body);
        }
        let clock = || testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock");
        let text = || testdb::strings(&conn, "SELECT content FROM note_view ORDER BY note_id");
        let old = clock();
        let content = text();
        testdb::exec(&conn, &feed::mark_stmt(feed::MARK_INDEXED, old));
        testdb::migrate(&conn, Some("020"), Some("021"));
        for i in 0..2 {
            let rows = testdb::rows(&conn, &pending_stmt(old + i, 1));
            let (stmts, reached, _) = batch_stmts(&mut rows.as_slice());
            assert_eq!(reached, Some(old + i + 1));
            testdb::exec_all(&conn, &stmts);
        }
        assert_eq!(clock(), old + 2);
        let rows = testdb::rows(&conn, &pending_stmt(clock(), 1));
        assert!(batch_stmts(&mut rows.as_slice()).0.is_empty());
        assert_eq!(text(), content);
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT target_norm FROM note_wikilinks ORDER BY src_note_id"
            ),
            ["first", "second"]
        );
    }

    #[test]
    fn pinning_a_large_note_does_not_read_or_rewrite_its_markdown() {
        let conn = testdb::migrated();
        let body = format!("#body [[Plan]] {}", "a".repeat(200_000));
        testdb::insert_note(&conn, "n", "u", "Title", &body);
        let rows = testdb::rows(&conn, &pending_stmt(0, INDEX_BATCH));
        let (stmts, mark, _) = batch_stmts(&mut rows.as_slice());
        testdb::exec_all(&conn, &stmts);
        conn.execute("UPDATE notes SET pinned=1 WHERE id='n'", [])
            .unwrap();
        let rows = testdb::rows(&conn, &pending_stmt(mark.unwrap(), INDEX_BATCH));
        let read = rows
            .iter()
            .filter_map(|r| r[3].as_str())
            .map(str::len)
            .sum::<usize>();
        let (stmts, reached, _) = batch_stmts(&mut rows.as_slice());
        assert_eq!((read, stmts.len()), (0, 0));
        assert_eq!(
            reached,
            Some(testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock"))
        );
    }

    #[test]
    fn pending_tags_survive_upgrade_and_a_late_batch_cannot_replace_the_new_index() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        testdb::migrate(&conn, None, Some("024"));
        testdb::insert_note(&conn, "n", "u", "Title", "#body [[Plan]]");
        let mark = testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock");
        testdb::exec(&conn, &feed::mark_stmt(feed::MARK_INDEXED, mark));
        let edit = |tag: &str| {
            conn.execute(
                "UPDATE notes SET props_json=json_object('tags',json_array(?)) WHERE id='n'",
                [tag],
            )
            .unwrap();
        };
        edit("first");
        testdb::migrate(&conn, Some("024"), None);
        let batch = |from| {
            let rows = testdb::rows(&conn, &pending_stmt(from, INDEX_BATCH));
            batch_stmts(&mut rows.as_slice())
        };
        let (old, reached, _) = batch(mark);
        crate::migration_tests::assert_local(&conn, &old);
        assert!(!old.is_empty());
        edit("second");
        let (new, _, _) = batch(reached.unwrap());
        assert!(!new.is_empty());
        testdb::exec_all(&conn, &new);
        let late = conn.unchecked_transaction().unwrap();
        let write = old.iter().try_for_each(|(sql, args)| {
            late.execute(sql, rusqlite::params_from_iter(testdb::bind(args)))
                .map(|_| ())
        });
        if write.is_ok() {
            late.commit().unwrap();
        } else {
            late.rollback().unwrap();
        }
        assert_eq!(
            testdb::strings(&conn, "SELECT tag FROM note_tags ORDER BY tag"),
            ["body", "second"]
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
        let (stmts, reached, _) = batch_stmts(&mut rows.as_slice());
        let third =
            testdb::scalar_i64(&conn, "SELECT feed_seq FROM note_view WHERE note_id = 'n2'");
        assert_eq!(reached, Some(third));
        testdb::exec_all(&conn, &stmts);
        let rows = testdb::rows(&conn, &pending_stmt(third, 3));
        let (stmts, reached, _) = batch_stmts(&mut rows.as_slice());
        assert_eq!(reached, Some(clock));
        testdb::exec_all(&conn, &stmts);
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_tags"),
            5
        );
        let rows = testdb::rows(&conn, &pending_stmt(clock, 3));
        let (stmts, reached, _) = batch_stmts(&mut rows.as_slice());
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
            edited_ms: 9000,
            update_count: 2,
        }
    }

    fn prior(
        conn: &rusqlite::Connection,
        docs: &[CollabMaterialized],
    ) -> HashMap<String, PriorView> {
        prior_views(&testdb::rows(conn, &prior_views_stmt(docs)))
    }

    #[test]
    fn materialization_preserves_linked_titles_and_rejects_late_updates() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "plan", "u1", "Plan", "stary");
        testdb::insert_note(&conn, "src", "u1", "Inna", "patrz [[Plan]]");
        let derived = derive("Inna", "patrz [[Plan]]", &[]);
        testdb::exec_all(&conn, &index_stmts("src", &derived, None));
        conn.execute_batch(
            "INSERT INTO note_updates (id, note_id, kind, data, author_user_id, node_id, created_at) \
             VALUES ('u1', 'plan', 1, x'00', 'u1', 'a', 5000), ('u2', 'plan', 1, x'00', 'u1', 'a', 9000);",
        )
        .unwrap();

        let first = [materialized("plan", "Plan", "stary", 10)];
        // The text was read before an older update arrived from a peer.
        conn.execute(
            "INSERT INTO note_updates (id, note_id, kind, data, author_user_id, node_id, created_at) \
             VALUES ('late', 'plan', 1, x'00', 'u2', 'b', 5000)", [],
        ).unwrap();
        testdb::exec(&conn, &view_stmt(&first[0]));
        let pending = || {
            testdb::scalar_i64(
                &conn,
                &format!(
                    "SELECT {} FROM notes n {} WHERE n.id='plan'",
                    crate::db::PENDING_SQL,
                    crate::db::VIEW_JOIN
                ),
            )
        };
        assert_eq!(pending(), 1);
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                "SELECT edited_ms FROM note_view WHERE note_id = 'plan'"
            ),
            9000
        );

        // A rename of a linked title and an edit: written only on the node
        // that wrote the newest update, never once per node.
        let next = [CollabMaterialized {
            update_count: 3,
            ..materialized("plan", "Plan 2027", "nowy", 20)
        }];
        let linked = vec![("plan".to_string(), "src".to_string())];
        let elsewhere = [CollabMaterialized {
            authored_here: false,
            ..next[0].clone()
        }];
        assert!(materialize_side_stmts(&elsewhere, &prior(&conn, &next), &linked, 1).is_empty());
        let side = materialize_side_stmts(&next, &prior(&conn, &next), &linked, 1);
        crate::migration_tests::assert_local(&conn, &side[..1]);
        assert!(conn
            .execute(
                &side[0].0,
                rusqlite::params_from_iter(testdb::bind(&side[0].1))
            )
            .is_err());
        testdb::exec(&conn, &view_stmt(&next[0]));
        testdb::exec_all(&conn, &side);
        assert_eq!(
            testdb::strings(&conn, "SELECT title_norm FROM note_title_aliases"),
            vec!["plan"]
        );
        // An older materialization arriving late changes nothing.
        assert_eq!(pending(), 0);
        let late = [materialized("plan", "Plan", "stary", 15)];
        let links = vec![("plan 2027".to_string(), "src".to_string())];
        assert!(materialize_side_stmts(&late, &prior(&conn, &late), &links, 2).is_empty());
        testdb::exec(&conn, &view_stmt(&late[0]));
        assert_eq!(
            testdb::strings(&conn, "SELECT title FROM note_view WHERE note_id = 'plan'"),
            vec!["Plan 2027"]
        );
    }
}
