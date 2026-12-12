// =============================================================================
// File: addons/notes/src/wikilinks.rs
// Purpose: wiki-links resolved for one reader. A `[[Title]]` is stored as
//          written (note_wikilinks, node-local); its target is looked up at
//          read time among the notes THIS reader may open, never stored, so
//          an author's link cannot lead a reader to a note hidden from them -
//          to that reader it looks like a missing note. A note is found by its
//          current title or by a former title kept as an alias (owner decision
//          D9). Order of several hits: current title before alias, own note,
//          then the most recently edited.
// Example: let targets = wikilinks::resolve(&ctx, "Budżet")?;
// =============================================================================

use std::collections::BTreeMap;

use tentaflow_addon_sdk::{sql_query, SqlRow, SqlValue};

use crate::db::{acl_params, acl_read_clause, ListRead, UserCtx};
use crate::errors::NotesError;
use crate::markup;

/// Distinct link targets looked up per note.
const MAX_TARGETS: usize = 200;
/// Backlinks listed at most.
const MAX_INCOMING: usize = 200;

/// A note a link may lead to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTarget {
    pub note_id: String,
    pub title: String,
    pub is_owner: bool,
    pub updated_at: i64,
    /// Found by a former title.
    pub by_alias: bool,
}

/// One outgoing link; `targets` empty = the reader has no such note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutLink {
    pub ord: i64,
    pub target_title: String,
    pub anchor: Option<String>,
    pub label: Option<String>,
    pub targets: Vec<LinkTarget>,
}

/// One note linking to the note in question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InLink {
    pub note_id: String,
    pub title: String,
    pub updated_at: i64,
}

/// Readable live notes whose current title or alias is one of the norms
/// `norms` (a subquery with a `norm` column) yields. Columns: norm, id,
/// title, owner, updated_at, by_alias. Placeholders: those of `norms`
/// twice, `acl_params`. The norms drive every join (CROSS JOIN fixes the
/// order in SQLite): left to the planner, a norm list from a subquery made it
/// walk every live note instead.
fn candidates_sql(group_count: usize, norms: &str) -> String {
    format!(
        "SELECT x.norm, n.id, n.title, n.owner_user_id, n.updated_at, x.alias FROM ( \
           SELECT t.norm, tn.note_id, 0 AS alias FROM ({norms}) t \
            CROSS JOIN note_title_norms tn ON tn.title_norm = t.norm \
           UNION ALL \
           SELECT t.norm, ta.note_id, 1 FROM ({norms}) t \
            CROSS JOIN note_title_aliases ta ON ta.title_norm = t.norm \
         ) x CROSS JOIN notes n ON n.id = x.note_id \
         WHERE n.deleted_at IS NULL AND {}",
        acl_read_clause(group_count)
    )
}

/// [`candidates_sql`] over explicit norms. Pure - tested on SQLite.
pub fn candidates_stmt(ctx: &UserCtx, norms: &[String]) -> (String, Vec<SqlValue>) {
    let list = vec!["SELECT ? AS norm"; norms.len().max(1)].join(" UNION ALL ");
    let values: Vec<SqlValue> = if norms.is_empty() {
        vec![SqlValue::Null]
    } else {
        norms.iter().map(|v| SqlValue::String(v.clone())).collect()
    };
    let mut params = values.clone();
    params.extend(values);
    params.extend(acl_params(ctx));
    (candidates_sql(ctx.group_ids.len(), &list), params)
}

/// Candidates per norm in preference order, one entry per note (its best
/// way of matching). Pure - unit-tested.
pub fn rank_candidates(rows: &[SqlRow], me: &str) -> BTreeMap<String, Vec<LinkTarget>> {
    let mut by_norm: BTreeMap<String, Vec<LinkTarget>> = BTreeMap::new();
    for r in rows {
        let (Some(norm), Some(id)) = (
            r.first().and_then(|v| v.as_str()),
            r.get(1).and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        by_norm.entry(norm.to_string()).or_default().push(LinkTarget {
            note_id: id.to_string(),
            title: r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            is_owner: r.get(3).and_then(|v| v.as_str()) == Some(me),
            updated_at: r.get(4).and_then(|v| v.as_i64()).unwrap_or(0),
            by_alias: r.get(5).and_then(|v| v.as_i64()) == Some(1),
        });
    }
    for list in by_norm.values_mut() {
        list.sort_by(|a, b| {
            (a.by_alias, !a.is_owner, std::cmp::Reverse(a.updated_at), &a.note_id).cmp(&(
                b.by_alias,
                !b.is_owner,
                std::cmp::Reverse(b.updated_at),
                &b.note_id,
            ))
        });
        let mut seen: Vec<String> = Vec::new();
        list.retain(|t| {
            let fresh = !seen.contains(&t.note_id);
            seen.push(t.note_id.clone());
            fresh
        });
    }
    by_norm
}

/// Notes the reader may open under `title`, best first.
pub fn resolve(ctx: &UserCtx, title: &str) -> Result<Vec<LinkTarget>, NotesError> {
    let norm = markup::norm_title(title);
    if norm.is_empty() {
        return Ok(Vec::new());
    }
    let (sql, params) = candidates_stmt(ctx, std::slice::from_ref(&norm));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("links read", e))?;
    Ok(rank_candidates(&rows, &ctx.user_id).remove(&norm).unwrap_or_default())
}

/// Links written in `note_id`, in text order. Columns: ord, target_norm,
/// target_title, anchor, label. Pure - tested on SQLite.
pub fn links_list(note_id: &str) -> ListRead {
    ListRead {
        sql: "SELECT ROW_NUMBER() OVER (ORDER BY ord) AS rn, \
                     ord, target_norm, target_title, anchor, label \
              FROM note_wikilinks WHERE src_note_id = ?"
            .into(),
        params: vec![SqlValue::String(note_id.to_string())],
        columns: 5,
    }
}

/// Candidates for every target `note_id` links to ([`candidates_sql`]
/// columns), the targets taken by a subquery so the list needs no read
/// before it. Their order is [`rank_candidates`]'s. Pure - tested on SQLite.
pub fn targets_list(ctx: &UserCtx, note_id: &str) -> ListRead {
    let norms = format!(
        "SELECT DISTINCT target_norm AS norm FROM note_wikilinks WHERE src_note_id = ? \
         ORDER BY 1 LIMIT {MAX_TARGETS}"
    );
    let mut params = vec![
        SqlValue::String(note_id.to_string()),
        SqlValue::String(note_id.to_string()),
    ];
    params.extend(acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT ROW_NUMBER() OVER () AS rn, c.* FROM ({}) c",
            candidates_sql(ctx.group_ids.len(), &norms)
        ),
        params,
        columns: 6,
    }
}

/// Outgoing links from the rows of [`links_list`] and [`targets_list`], each
/// resolved for the reader `me`.
pub fn outgoing_from_rows(links: &[SqlRow], targets: &[SqlRow], me: &str) -> Vec<OutLink> {
    let ranked = rank_candidates(targets, me);
    links
        .iter()
        .map(|r| {
            let norm = r.get(1).and_then(|v| v.as_str()).unwrap_or("");
            OutLink {
                ord: r.first().and_then(|v| v.as_i64()).unwrap_or(0),
                target_title: r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                anchor: r.get(3).and_then(|v| v.as_str()).map(str::to_string),
                label: r.get(4).and_then(|v| v.as_str()).map(str::to_string),
                targets: ranked.get(norm).cloned().unwrap_or_default(),
            }
        })
        .collect()
}

/// Readable live notes linking to `note_id` by its current title (`title`)
/// or a former one, newest first. Columns: id, title, updated_at. Pure -
/// tested on SQLite.
pub fn incoming_list(ctx: &UserCtx, note_id: &str, title: &str) -> ListRead {
    let current = markup::norm_title(title);
    // An empty title names no note: a NULL norm joins nothing.
    let current = if current.is_empty() {
        SqlValue::Null
    } else {
        SqlValue::String(current)
    };
    let mut params = vec![
        SqlValue::String(note_id.to_string()),
        current,
        SqlValue::String(note_id.to_string()),
    ];
    params.extend(acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT * FROM (SELECT ROW_NUMBER() OVER (ORDER BY d.updated_at DESC, d.id) AS rn, \
                    d.id, d.title, d.updated_at \
             FROM (SELECT DISTINCT n.id, n.title, n.updated_at \
                   FROM (SELECT title_norm AS norm FROM note_title_aliases WHERE note_id = ? \
                         UNION SELECT ?) t \
                   CROSS JOIN note_wikilinks w ON w.target_norm = t.norm \
                   CROSS JOIN notes n ON n.id = w.src_note_id \
                   WHERE w.src_note_id != ? AND n.deleted_at IS NULL AND {}) d) \
             WHERE rn <= {MAX_INCOMING}",
            acl_read_clause(ctx.group_ids.len())
        ),
        params,
        columns: 3,
    }
}

pub fn incoming_from_rows(rows: &[SqlRow]) -> Vec<InLink> {
    rows.iter()
        .filter_map(|r| {
            Some(InLink {
                note_id: r.first()?.as_str()?.to_string(),
                title: r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                updated_at: r.get(2).and_then(|v| v.as_i64()).unwrap_or(0),
            })
        })
        .collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{index, testdb};

    fn ctx(user: &str) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: vec![],
        }
    }

    fn note(conn: &rusqlite::Connection, id: &str, owner: &str, title: &str, content: &str, updated: i64) {
        testdb::insert_note(conn, id, owner, title, content);
        conn.execute("UPDATE notes SET updated_at = ?1 WHERE id = ?2", rusqlite::params![updated, id])
            .unwrap();
        testdb::exec_all(conn, &index::index_stmts(id, &index::derive(title, content, &[])));
    }

    /// The reader's own note wins over a newer shared one, a hidden note is
    /// never a target, a former title still resolves (after the current
    /// ones) and backlinks come only from readable notes.
    #[test]
    fn links_resolve_per_reader() {
        let conn = testdb::migrated();
        note(&conn, "src", "u1", "Źródło", "Zobacz [[Budżet]] i [[Stary plan#Q1]] oraz [[Brak]]", 5);
        note(&conn, "mine", "u1", "Budżet", "", 1);
        note(&conn, "shared", "u2", "BUDZET", "", 9);
        note(&conn, "hidden", "u3", "Budżet", "", 10);
        note(&conn, "plan", "u1", "Plan 2027", "", 3);
        note(&conn, "back", "u2", "Odwołanie", "[[budzet]]", 4);
        note(&conn, "secret", "u3", "Ukryte", "[[Budżet]]", 4);
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at) VALUES
               ('shared', 'user', 'u1', 'read', 'u2', 1), ('back', 'user', 'u1', 'read', 'u2', 1);
             INSERT INTO note_title_aliases (note_id, title_norm, created_at) VALUES ('plan', 'stary plan', 1);",
        )
        .unwrap();
        let me = ctx("u1");
        let norms = vec!["budzet".to_string(), "stary plan".into(), "brak".into()];
        let ranked = rank_candidates(&testdb::rows(&conn, &candidates_stmt(&me, &norms)), "u1");
        let budzet: Vec<&str> = ranked["budzet"].iter().map(|t| t.note_id.as_str()).collect();
        assert_eq!(budzet, vec!["mine", "shared"]);
        assert!(ranked["stary plan"][0].by_alias);
        assert_eq!(ranked["stary plan"][0].note_id, "plan");
        assert!(!ranked.contains_key("brak"));
        // Another reader sees only what they may open.
        let ranked = rank_candidates(&testdb::rows(&conn, &candidates_stmt(&ctx("u3"), &norms)), "u3");
        let budzet: Vec<&str> = ranked["budzet"].iter().map(|t| t.note_id.as_str()).collect();
        assert_eq!(budzet, vec!["hidden"]);
        // The panel's list of the same targets resolves the same way.
        let targets = testdb::list_rows(&conn, &targets_list(&me, "src"));
        let out = outgoing_from_rows(&testdb::list_rows(&conn, &links_list("src")), &targets, "u1");
        let firsts: Vec<Option<&str>> =
            out.iter().map(|l| l.targets.first().map(|t| t.note_id.as_str())).collect();
        assert_eq!(firsts, vec![Some("mine"), Some("plan"), None]);
        // Backlinks of "mine": its own linking note and the readable shared
        // one, not the hidden one; "plan" is found by its former title.
        let back = |id: &str, title: &str| -> Vec<String> {
            incoming_from_rows(&testdb::list_rows(&conn, &incoming_list(&me, id, title)))
                .into_iter()
                .map(|l| l.note_id)
                .collect()
        };
        assert_eq!(back("mine", "Budżet"), vec!["src", "back"]);
        assert_eq!(back("plan", "Plan 2027"), vec!["src"]);
        // A trashed source is no backlink.
        conn.execute("UPDATE notes SET deleted_at = 1 WHERE id = 'back'", []).unwrap();
        assert_eq!(back("mine", "Budżet"), vec!["src"]);
    }
}
