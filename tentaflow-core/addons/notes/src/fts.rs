// =============================================================================
// File: addons/notes/src/fts.rs
// Purpose: word search over the node-local FTS5 index of live notes (title,
//          body, tags, and a transliterated copy for letters unicode61 does
//          not fold, such as Polish ł), kept by triggers on the materialized
//          text in note_view. Every typed word is a prefix query, so "umow"
//          finds "umowa" and "umowy"; results pass the read ACL in the
//          ranking statement and come ranked by bm25; the highlighted snippet
//          is cut here from the bodies of the shown hits only.
// Example: let hits = fts::search(&ctx, "lodz umow")?;
// =============================================================================

use crate::errors::NotesError;
use std::collections::HashMap;

use tentaflow_addon_sdk::{sql_query, SqlRow, SqlValue};
use tentaflow_sdk_spec::fold::{fold, fold_char};

use crate::db::{acl_params, acl_read_clause, UserCtx};

/// Hits returned at most.
pub const MAX_HITS: usize = 50;
/// Words of a query used at most.
const MAX_TERMS: usize = 16;
/// Characters of the plain-text fallback snippet.
const FALLBACK_CHARS: usize = 160;
/// Words of a snippet around the first hit.
const SNIPPET_WORDS: usize = 16;
/// Characters of the body a snippet is cut from (a hit only further in
/// gives the start of the body).
const SNIPPET_SOURCE_CHARS: usize = 32_768;

/// One search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub note_id: String,
    pub title: String,
    /// Snippet as (text, highlighted) runs.
    pub snippet: Vec<(String, bool)>,
    pub owner_id: String,
    pub updated_at: i64,
    pub is_owner: bool,
}

/// Shortest word of a query, in characters.
pub const MIN_TERM_CHARS: usize = 2;

/// Folded words of a query, at least [`MIN_TERM_CHARS`] long.
pub fn terms(query: &str) -> Vec<String> {
    fold(query)
        .split(|c: char| !c.is_alphanumeric())
        // A one-letter prefix matches most of the index and costs the whole
        // scan; it narrows nothing a longer word would not.
        .filter(|t| t.chars().count() >= MIN_TERM_CHARS)
        .take(MAX_TERMS)
        .map(str::to_string)
        .collect()
}

/// FTS5 expression: every word as a quoted prefix, all required. `None` for
/// a query without words. Pure - unit-tested.
pub fn match_expression(query: &str) -> Option<String> {
    let t = terms(query);
    if t.is_empty() {
        return None;
    }
    Some(
        t.iter()
            .map(|w| format!("\"{w}\"*"))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Step one of the search: the best `limit` notes the reader may see.
/// Columns: id, title, owner, updated_at. No snippet here - SQLite
/// computes result columns before it sorts, so a snippet in this statement
/// would be built for every match (all of a short prefix's notes), not just
/// the ones shown. Pure - tested on SQLite.
pub fn rank_stmt(ctx: &UserCtx, expr: &str, limit: usize) -> (String, Vec<SqlValue>) {
    let mut params = vec![SqlValue::String(expr.to_string())];
    params.extend(acl_params(ctx));
    params.push(SqlValue::I64(limit as i64));
    (
        format!(
            "SELECT n.id, v.title, n.owner_user_id, n.updated_at \
             FROM note_fts f JOIN notes n ON n.id = f.note_id \
             LEFT JOIN note_view v ON v.note_id = n.id \
             WHERE note_fts MATCH ? AND n.deleted_at IS NULL AND n.purged_at IS NULL AND {} \
             ORDER BY bm25(note_fts, 0.0, 10.0, 1.0, 4.0, 1.0), n.updated_at DESC, n.id \
             LIMIT ?",
            acl_read_clause(ctx.group_ids.len())
        ),
        params,
    )
}

/// Step two: the start of the body of the ranked notes, read by key. The
/// snippet is cut from it here rather than by FTS `snippet()`, which needs
/// the MATCH evaluated again (as costly as the first pass for a short
/// prefix). `None` for no rows. Pure - tested on SQLite.
pub fn bodies_stmt(note_ids: &[&str]) -> Option<(String, Vec<SqlValue>)> {
    if note_ids.is_empty() {
        return None;
    }
    Some((
        format!(
            "SELECT note_id, substr(content, 1, {SNIPPET_SOURCE_CHARS}) FROM note_view WHERE note_id IN ({})",
            vec!["?"; note_ids.len()].join(", ")
        ),
        note_ids.iter().map(|id| SqlValue::String((*id).to_string())).collect(),
    ))
}

/// Snippet of `body`: [`SNIPPET_WORDS`] words around the first word that
/// starts with one of `terms` (compared folded), every such word marked,
/// "..." where text was cut. Without such a word (the hit was in the title
/// or the tags), the start of the body. Pure - unit-tested.
pub fn snippet(body: &str, terms: &[String]) -> Vec<(String, bool)> {
    let words = word_spans(body);
    let hit = words.iter().position(|&(a, b)| {
        let mut folded = String::new();
        for c in body[a..b].chars() {
            fold_char(c, &mut folded);
        }
        terms.iter().any(|t| folded.starts_with(t.as_str()))
    });
    let Some(hit) = hit else {
        return folded_segments(&crate::db::note_preview(body, FALLBACK_CHARS), terms);
    };
    let first = hit.saturating_sub(SNIPPET_WORDS / 3);
    let last = (first + SNIPPET_WORDS).min(words.len()) - 1;
    let text = body[words[first].0..words[last].1].replace(['\n', '\r', '\t'], " ");
    let mut out = folded_segments(&text, terms);
    if first > 0 {
        out.insert(0, ("...".into(), false));
    }
    if last + 1 < words.len() {
        out.push(("...".into(), false));
    }
    out
}

/// Byte ranges of the words (alphanumeric runs) of `text`.
fn word_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(a)) => {
                spans.push((a, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        spans.push((a, text.len()));
    }
    spans
}

/// Runs of `text` with every word starting with one of `terms` (compared
/// folded, so "lodz" marks "Łódź") highlighted. Used when the hit came from
/// the transliterated column, which FTS cannot mark in the original text.
/// Pure - unit-tested.
pub fn folded_segments(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<(String, bool)> = Vec::new();
    let push = |s: String, on: bool, out: &mut Vec<(String, bool)>| {
        if s.is_empty() {
            return;
        }
        match out.last_mut() {
            Some(last) if last.1 == on => last.0.push_str(&s),
            _ => out.push((s, on)),
        }
    };
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_alphanumeric() {
            push(chars[i].to_string(), false, &mut out);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_alphanumeric() {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        let mut folded = String::new();
        for c in &chars[start..i] {
            fold_char(*c, &mut folded);
        }
        let hit = terms.iter().any(|t| folded.starts_with(t.as_str()));
        push(word, hit, &mut out);
    }
    out
}

/// Ids of the ranked rows, in rank order.
fn ranked_ids(ranked: &[SqlRow]) -> Vec<&str> {
    ranked.iter().filter_map(|r| r.first()?.as_str()).collect()
}

/// Hits of the ranked rows (rank order) with snippets cut from the bodies.
fn parse_hits(ranked: &[SqlRow], bodies: &[SqlRow], me: &str, terms: &[String]) -> Vec<Hit> {
    let texts: HashMap<&str, &str> = bodies
        .iter()
        .filter_map(|r| Some((r.first()?.as_str()?, r.get(1)?.as_str().unwrap_or(""))))
        .collect();
    ranked
        .iter()
        .filter_map(|r| {
            let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let id = r.first()?.as_str()?;
            Some(Hit {
                note_id: id.to_string(),
                title: s(1),
                snippet: snippet(texts.get(id).copied().unwrap_or(""), terms),
                owner_id: s(2),
                updated_at: r.get(3).and_then(|v| v.as_i64()).unwrap_or(0),
                is_owner: s(2) == me,
            })
        })
        .collect()
}

/// Notes the user may read that hold every word of `query`, best first.
pub fn search(ctx: &UserCtx, query: &str) -> Result<Vec<Hit>, NotesError> {
    let Some(expr) = match_expression(query) else {
        return Ok(Vec::new());
    };
    let (sql, params) = rank_stmt(ctx, &expr, MAX_HITS);
    let ranked = sql_query(&sql, &params).map_err(|e| NotesError::internal("word search", e))?;
    let bodies = match bodies_stmt(&ranked_ids(&ranked)) {
        Some((sql, params)) => {
            sql_query(&sql, &params).map_err(|e| NotesError::internal("word search", e))?
        }
        None => Vec::new(),
    };
    Ok(parse_hits(&ranked, &bodies, &ctx.user_id, &terms(query)))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    fn ctx(user: &str) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: vec![],
        }
    }

    fn found(conn: &rusqlite::Connection, user: &str, q: &str) -> Vec<Hit> {
        let expr = match_expression(q).unwrap();
        let ranked = testdb::rows(conn, &rank_stmt(&ctx(user), &expr, MAX_HITS));
        let bodies = bodies_stmt(&ranked_ids(&ranked))
            .map(|stmt| testdb::rows(conn, &stmt))
            .unwrap_or_default();
        parse_hits(&ranked, &bodies, user, &terms(q))
    }

    fn ids(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.note_id.as_str()).collect()
    }

    #[test]
    fn match_expression_quotes_folded_prefixes() {
        assert_eq!(
            match_expression("  Łódź, UMOW!  ").unwrap(),
            "\"lodz\"* \"umow\"*"
        );
        assert_eq!(
            match_expression("\" OR * NEAR( )"),
            Some("\"or\"* \"near\"*".into())
        );
        assert_eq!(match_expression(" - * "), None);
        assert_eq!(match_expression("a b umowa x"), Some("\"umowa\"*".into()));
        assert_eq!(match_expression("a ł"), None);
    }

    /// "lodz" finds "Łódź" (ł is folded only through the transliterated
    /// column), "umow" finds both "umowa" and "umowy"; other users' private
    /// notes and trashed notes stay out; title outranks body.
    #[test]
    fn search_folds_prefixes_and_honours_acl_and_trash() {
        let conn = testdb::migrated();
        testdb::insert_note(
            &conn,
            "city",
            "u1",
            "Wyjazd",
            "Spotkanie w Łodzi, potem Łódź Kaliska.",
        );
        testdb::insert_note(&conn, "a", "u1", "Umowa najmu", "treść");
        testdb::insert_note(&conn, "b", "u1", "Notatka", "Dwie umowy do podpisu");
        testdb::insert_note(&conn, "foreign", "u2", "Umowa obca", "umowa");
        testdb::insert_note(&conn, "shared", "u2", "Inna", "umowy wspólne");
        testdb::insert_note(&conn, "trashed", "u1", "Umowa stara", "umowa");
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('shared', 'user', 'u1', 'read', 'u2', 1);
             UPDATE notes SET deleted_at = 5 WHERE id = 'trashed';",
        )
        .unwrap();

        let hits = found(&conn, "u1", "lodz");
        assert_eq!(ids(&hits), vec!["city"]);
        assert!(
            hits[0].snippet.iter().any(|(t, on)| *on && t == "Łódź"),
            "{:?}",
            hits[0].snippet
        );

        let hits = found(&conn, "u1", "umow");
        assert_eq!(ids(&hits)[0], "a", "a title hit ranks first");
        let mut got = ids(&hits);
        got.sort();
        assert_eq!(got, vec!["a", "b", "shared"]);
        let b = hits.iter().find(|h| h.note_id == "b").unwrap();
        assert!(b.snippet.iter().any(|(t, on)| *on && t == "umowy"));

        // Restored from the trash, the note is searchable again.
        conn.execute(
            "UPDATE notes SET deleted_at = NULL WHERE id = 'trashed'",
            [],
        )
        .unwrap();
        assert!(ids(&found(&conn, "u1", "stara")).contains(&"trashed"));
        // Tags are searchable.
        testdb::exec_all(
            &conn,
            &crate::index::index_stmts(
                "b",
                &crate::index::derive("Notatka", "", &["projekt-x".into()]),
            ),
        );
        assert_eq!(ids(&found(&conn, "u1", "projekt")), vec!["b"]);
        // Content edits reach the index.
        conn.execute(
            "UPDATE notes SET content = 'zupełnie inne' WHERE id = 'b'",
            [],
        )
        .unwrap();
        assert!(!ids(&found(&conn, "u1", "umow")).contains(&"b"));
        assert_eq!(ids(&found(&conn, "u1", "zupelnie")), vec!["b"]);
    }

    #[test]
    fn snippet_is_a_window_around_the_first_hit() {
        let body: String = (0..40).map(|i| format!("w{i} ")).collect::<String>() + "Łódź koniec";
        let got = snippet(&body, &["lodz".to_string()]);
        assert_eq!(got.first().unwrap().0, "...");
        assert!(got.iter().any(|(t, on)| *on && t == "Łódź"));
        assert_eq!(got.last().unwrap(), &(" koniec".to_string(), false));
        // No hit in the body: the start of the body, unmarked.
        assert_eq!(
            snippet("krótki tekst", &["zzz".into()]),
            vec![("krótki tekst".into(), false)]
        );
        assert_eq!(snippet("", &["a".into()]), Vec::<(String, bool)>::new());
    }
}
