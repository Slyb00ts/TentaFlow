// =============================================================================
// File: addons/notes/src/fts.rs
// Purpose: word search over the node-local FTS5 index of live notes (title,
//          body, tags, and a transliterated copy for letters unicode61 does
//          not fold, such as Polish ł), kept by triggers on the materialized
//          text in note_view. Every typed word is a prefix query, so "umow"
//          finds "umowa" and "umowy"; results pass the read ACL in the
//          ranking statement and come ranked by bm25; the highlighted snippet
//          is cut here from the bodies of the shown hits only.
// Example: let hits = fts::search(&ctx, "lodz umow", "all")?;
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
/// Bytes of one line read as markdown on each side of a hit.
const PASSAGE_SIDE_BYTES: usize = 1024;
/// Hits in parts nobody sees (link targets) passed over at most before the
/// snippet falls back to the start of the body.
const SNIPPET_TRIES: usize = 4;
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
pub fn rank_stmt(ctx: &UserCtx, expr: &str, limit: usize, scope: &str) -> (String, Vec<SqlValue>) {
    let mut params = vec![SqlValue::String(expr.to_string())];
    params.extend(acl_params(ctx));
    let (restriction, values) = crate::db::scope_clause(scope, ctx);
    params.extend(values);
    params.push(SqlValue::I64(limit as i64));
    (
        format!(
            "SELECT n.id, v.title, n.owner_user_id, n.updated_at \
             FROM note_fts f JOIN notes n ON n.id = f.note_id \
             LEFT JOIN note_view v ON v.note_id = n.id \
             WHERE note_fts MATCH ? AND n.deleted_at IS NULL AND n.purged_at IS NULL AND {}{restriction} \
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

/// Snippet of `body`: [`SNIPPET_WORDS`] words of the text a reader sees,
/// around the first of them that starts with one of `terms` (compared
/// folded), every such word marked, "..." where text was cut. Without such a
/// word (the hit was in the title, the tags or a link target), the start of
/// the body. Pure - unit-tested.
pub fn snippet(body: &str, terms: &[String]) -> Vec<(String, bool)> {
    let words = word_spans(body);
    let mut from_word = 0;
    for _ in 0..SNIPPET_TRIES {
        let Some(hit) = find_hit(body, &words[from_word..], terms) else {
            break;
        };
        let hit = from_word + hit;
        let (from, to) = passage(body, &words, hit);
        // Only the passage is read as markdown: a whole body per hit would
        // cost more fuel than the search itself.
        let plain = crate::markup::plain_text(&body[from..to]);
        let text = plain.split_whitespace().collect::<Vec<_>>().join(" ");
        let seen = word_spans(&text);
        let Some(at) = find_hit(&text, &seen, terms) else {
            // The hit stands in a part nobody sees, such as a link target.
            from_word = words.partition_point(|w| w.0 < to).max(hit + 1);
            continue;
        };
        let first = at.saturating_sub(SNIPPET_WORDS / 3);
        let last = (first + SNIPPET_WORDS).min(seen.len()) - 1;
        let mut out = folded_segments(&text[seen[first].0..seen[last].1], terms);
        let has_words = |s: &str| s.contains(char::is_alphanumeric);
        if first > 0 || has_words(&body[..from]) {
            out.insert(0, ("...".into(), false));
        }
        if last + 1 < seen.len() || has_words(&body[to..]) {
            out.push(("...".into(), false));
        }
        return out;
    }
    folded_segments(&crate::db::note_preview(body, FALLBACK_CHARS), terms)
}

/// Index of the first of `words` that starts with one of `terms`.
fn find_hit(text: &str, words: &[(usize, usize)], terms: &[String]) -> Option<usize> {
    words.iter().position(|&(a, b)| {
        let mut folded = String::new();
        for c in text[a..b].chars() {
            fold_char(c, &mut folded);
        }
        terms.iter().any(|t| folded.starts_with(t.as_str()))
    })
}

/// Byte range of the markdown a snippet around word `hit` is read from: the
/// whole lines of the words around it, so no mark is cut from the text it
/// belongs to. In a line longer than [`PASSAGE_SIDE_BYTES`] on a side of the
/// hit, the range ends between words there and outside links.
fn passage(body: &str, words: &[(usize, usize)], hit: usize) -> (usize, usize) {
    let near = words[hit.saturating_sub(SNIPPET_WORDS / 3)].0;
    let far = words[(hit + SNIPPET_WORDS).min(words.len() - 1)].1;
    let mut from = body[..near].rfind('\n').map_or(0, |n| n + 1);
    let mut to = body[far..].find('\n').map_or(body.len(), |n| far + n);
    let (start, end) = words[hit];
    if start - from > PASSAGE_SIDE_BYTES {
        let cut = body.floor_char_boundary(start - PASSAGE_SIDE_BYTES);
        let cut = body[cut..to]
            .find(char::is_whitespace)
            .map_or(to, |n| cut + n);
        let line = body[..cut].rfind('\n').map_or(0, |n| n + 1);
        from = cut + link_tail(&body[line..cut], &body[cut..to]);
    }
    if to - end > PASSAGE_SIDE_BYTES {
        let cut = body.floor_char_boundary(end + PASSAGE_SIDE_BYTES);
        to = body[..cut]
            .rfind(char::is_whitespace)
            .map_or(end, |n| n.max(end))
            .max(from);
        // Half a wiki link would show its target in place of its label; half
        // of any other link shows its label only.
        if let Some(open) = body[from..to].rfind("[[") {
            if !body[from + open..to].contains("]]") {
                to = from + open;
            }
        }
    }
    (from, to)
}

/// Bytes of `rest` that still belong to the link `line` was cut in: 0 when the
/// cut stands outside links, all of `rest` when the link does not end in it.
fn link_tail(line: &str, rest: &str) -> usize {
    let past = |from: usize, end: &str| {
        rest[from..]
            .find(end)
            .map_or(rest.len(), |n| from + n + end.len())
    };
    let open_since = |open: &str, close: &str| {
        line.rfind(open)
            .is_some_and(|n| !line[n + open.len()..].contains(close))
    };
    let target = if open_since("[[", "]]") {
        return past(0, "]]");
    } else if open_since("](", ")") {
        0
    } else if open_since("[", "]") {
        let label = past(0, "]");
        if !rest[label..].starts_with('(') {
            return label;
        }
        label
    } else {
        return 0;
    };
    let end = past(target, ")");
    if rest[end..].starts_with('{') {
        past(end, "}")
    } else {
        end
    }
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
            let id = r.first()?.as_str()?;
            parse_hit(r, texts.get(id).copied().unwrap_or(""), me, terms)
        })
        .collect()
}

fn parse_hit(r: &SqlRow, body: &str, me: &str, terms: &[String]) -> Option<Hit> {
    let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let id = r.first()?.as_str()?;
    Some(Hit {
        note_id: id.to_string(),
        title: s(1),
        snippet: snippet(body, terms),
        owner_id: s(2),
        updated_at: r.get(3).and_then(|v| v.as_i64()).unwrap_or(0),
        is_owner: s(2) == me,
    })
}

/// Directory changes can precede collection removals. Report only which
/// kinds of membership a displayed hit depends on, never the grant list.
pub(crate) fn dependencies(
    ctx: &UserCtx,
    hits: &[Hit],
) -> Result<HashMap<String, (bool, bool)>, NotesError> {
    let ids: Vec<_> = hits.iter().filter(|h| !h.is_owner).collect();
    if ids.is_empty() || (ctx.group_ids.is_empty() && ctx.project_ids.is_empty()) {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT s.note_id,
                min(s.subject_type IN ('group','project')),
                min(s.subject_type='project')
         FROM effective_note_shares s
         WHERE s.note_id IN ({}) AND s.revoked=0 AND {} GROUP BY s.note_id",
        crate::db::placeholders(ids.len()),
        crate::db::share_subject_clause(ctx.group_ids.len()),
    );
    let mut params: Vec<_> = ids
        .iter()
        .map(|h| SqlValue::String(h.note_id.clone()))
        .collect();
    params.extend(acl_params(ctx).into_iter().skip(1));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("search access", e))?;
    let mut grants = HashMap::new();
    for row in rows {
        if let [SqlValue::String(id), SqlValue::I64(member), SqlValue::I64(project)] =
            row.as_slice()
        {
            grants.insert(id.clone(), (*member != 0, *project != 0));
        }
    }
    Ok(grants)
}

/// Core returns navigation IDs only. Check the ACL again in the same
/// snapshot as the titles and snippets, including after a replicated revoke.
pub fn panel_search(ctx: &UserCtx, query: &str) -> Result<(Vec<Hit>, bool), NotesError> {
    let Some(phrase) = query
        .strip_prefix('"')
        .and_then(|q| q.strip_suffix('"'))
        .or_else(|| query.strip_prefix('„').and_then(|q| q.strip_suffix('”')))
        .or_else(|| query.strip_prefix('“').and_then(|q| q.strip_suffix('”')))
    else {
        return Ok((search(ctx, query, "all")?, false));
    };
    let phrase = phrase.trim();
    if !phrase.chars().any(char::is_alphanumeric) {
        return Ok((Vec::new(), false));
    }
    // Collection delivery moves changed IDs into the durable outbox in
    // the same transaction as the fanout mark. Inspect both queues before
    // asking Core, including edits made since the last delivery tick.
    let dirty = sql_query(
        &format!(
            "WITH changes(note_id) AS (
               SELECT note_id FROM note_knowledge_dirty
               UNION ALL SELECT id FROM notes
                 WHERE feed_seq > coalesce((SELECT seq FROM note_feed_marks WHERE name='fanout'),0)
               UNION ALL SELECT note_id FROM note_view
                 WHERE feed_seq > coalesce((SELECT seq FROM note_feed_marks WHERE name='fanout'),0)
             )
             SELECT 1 FROM changes d CROSS JOIN notes n ON n.id=d.note_id
             WHERE n.deleted_at IS NULL AND n.purged_at IS NULL AND {} LIMIT 1",
            acl_read_clause(ctx.group_ids.len()),
        ),
        &acl_params(ctx),
    )
    .map_err(|e| NotesError::internal("phrase refresh", e))?;
    let result = tentaflow_addon_sdk::knowledge_search_ids(crate::index::COLLAB_STORE, phrase, 10)
        .map_err(|e| match e {
            tentaflow_addon_sdk::AbiError::NoAvailableTarget => NotesError::IndexBuilding,
            _ => NotesError::from_host("phrase search", e),
        })?;
    let pending = result.pending || !dirty.is_empty();
    let ids = result.ids;
    if ids.is_empty() {
        return Ok((Vec::new(), pending));
    }
    let sql = format!(
        "SELECT n.id, v.title, n.owner_user_id, n.updated_at, substr(v.content, 1, {SNIPPET_SOURCE_CHARS})
        FROM notes n JOIN note_view v ON v.note_id=n.id
        WHERE n.id IN ({}) AND n.deleted_at IS NULL AND n.purged_at IS NULL AND {}",
        crate::db::placeholders(ids.len()),
        acl_read_clause(ctx.group_ids.len()),
    );
    let mut params = ids
        .iter()
        .cloned()
        .map(SqlValue::String)
        .collect::<Vec<_>>();
    params.extend(acl_params(ctx));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("phrase matches", e))?;
    let terms = terms(phrase);
    let hits = ids
        .iter()
        .filter_map(|id| {
            let row = rows
                .iter()
                .find(|r| r.first().and_then(SqlValue::as_str) == Some(id.as_str()))?;
            parse_hit(row, row.get(4)?.as_str()?, &ctx.user_id, &terms)
        })
        .collect();
    Ok((hits, pending))
}

/// Notes the user may read that hold every word of `query`, best first.
pub fn search(ctx: &UserCtx, query: &str, scope: &str) -> Result<Vec<Hit>, NotesError> {
    let Some(expr) = match_expression(query) else {
        return Ok(Vec::new());
    };
    let (sql, params) = rank_stmt(ctx, &expr, MAX_HITS, scope);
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
            project_ids: Vec::new(),
        }
    }

    fn found(conn: &rusqlite::Connection, user: &str, q: &str) -> Vec<Hit> {
        let expr = match_expression(q).unwrap();
        let ranked = testdb::rows(conn, &rank_stmt(&ctx(user), &expr, MAX_HITS, "all"));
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
                None,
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
        // A reader sees text, not the marks of a table or a link.
        let got = snippet(
            "**Zobacz** [[Plan wdrożenia]]\n\n| Etap | Kwota |\n|---|---|\n| x | 1 |",
            &["wdroz".to_string()],
        );
        let shown: String = got.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(shown, "Zobacz Plan wdrożenia Etap Kwota x 1");
        assert!(got.contains(&("wdrożenia".to_string(), true)));
        // No hit in the body: the start of the body, unmarked.
        assert_eq!(
            snippet("krótki tekst", &["zzz".into()]),
            vec![("krótki tekst".into(), false)]
        );
        assert_eq!(snippet("", &["a".into()]), Vec::<(String, bool)>::new());
    }

    /// A snippet cut between the words of a link showed its hidden target
    /// ("Spec](https://hidden...").
    #[test]
    fn snippet_never_shows_the_hidden_part_of_a_link() {
        let shown = |body: &str, term: &str| -> String {
            let got = snippet(body, &[term.to_string()]);
            got.iter().map(|(t, _)| t.as_str()).collect()
        };
        let words = |w: &str, n: usize| vec![w; n].join(" ");
        let line = format!(
            "{} [Spec](https://hidden.example/path) ![Foto](note-file:hidden){{width=3}} \
             [[hidden target|Etykieta]] `kod` &amp; {}",
            words("przed", 8),
            words("po", 20)
        );
        assert_eq!(
            shown(&line, "spec"),
            "...przed przed przed przed przed Spec Foto Etykieta kod & po po po po po po po..."
        );
        for term in ["spec", "foto", "etykieta", "kod", "po", "przed"] {
            let got = shown(&line, term);
            assert!(!got.contains("hidden") && !got.contains(']'), "{got}");
        }
        // A hit only in a target shows the start of the body, a later
        // visible one is preferred.
        assert!(shown(&line, "hidden").starts_with("przed przed"));
        let later = format!(
            "[Spec](https://hidden.example)\n{}\nhidden tu",
            words("x", 30)
        );
        assert!(shown(&later, "hidden").ends_with("hidden tu"));

        // One line and links longer than the part read, the cut falling
        // anywhere in them.
        let url = format!("https://hidden.example/{}", "hidden/".repeat(300));
        let titled = format!("{url} \"{}\"", words("hidden", 300));
        for pad in (0..1200).step_by(7) {
            for link in [
                format!("[Spec]({url})"),
                format!("[Spec]({titled})"),
                format!("![Spec]({url}){{title=\"hidden\"}}"),
                format!("[[{}|Spec]]", words("hidden", 300)),
                format!("[{}](hidden)", words("etykieta", 200)),
            ] {
                let gap = "y ".repeat(pad / 2);
                for body in [
                    format!("{link} {gap}trafienie"),
                    format!("trafienie {gap}{link}"),
                ] {
                    let got = shown(&body, "trafienie");
                    assert!(got.contains("trafienie"), "{got}");
                    assert!(!got.contains("hidden") && !got.contains(']'), "{got}");
                }
            }
        }
    }
}
