// =============================================================================
// File: addons/notes/src/access.rs
// Purpose: who may read or write a note's document, for many (note, user)
//          pairs at once: Core's export `on_collab_access` (asked after a
//          replicated write that may change access), its export
//          `on_file_access` (may a user read a note's attachments: anyone
//          who may read the note) and the revocations
//          the addon makes itself after a local write (share change, trash,
//          purge, shrunk group or project membership). The same ACL as every read and
//          write path: owner, or a live share to the user, one of their
//          groups, projects or the organization; write needs a write share.
//          The trash is read-only and visible only to the owner. A purged or missing note,
//          an inactive or unknown-to-Core user give no access (fail closed).
// Example: let reply = access::answer(&input);
//          access::revoke_lowered(note_id, &before, &after);
// =============================================================================

use std::collections::{BTreeMap, HashMap};

use tentaflow_addon_sdk::{
    collab_revoke, directory_users, log, sql_query, CollabAccess, CollabAccessAnswer,
    CollabAccessInput, CollabAccessOutput, FileAccess, FileAccessAnswer, FileAccessInput,
    FileAccessOutput, SqlRow, SqlValue,
};

use crate::errors::NotesError;
use crate::feed::Member;
use crate::links::{active_readers, Reader};

/// Keep five parameters per pair below the host limit.
const PAIRS_PER_STMT: usize = 192;

/// One question: may `user_id`, member of `groups`, open `doc_id`?
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub doc_id: String,
    pub user_id: String,
    pub groups: Vec<String>,
    pub projects: Vec<String>,
}

/// Access of every pair in one statement; row `i` answers `pairs[i]`
/// (columns: index, access as 1 write / 0 read / NULL none). Pure - tested
/// on SQLite.
pub fn access_stmt(pairs: &[Pair]) -> (String, Vec<SqlValue>) {
    let rows: Vec<&str> = pairs.iter().map(|_| "(?, ?, ?, ?, ?)").collect();
    let mut params = Vec::with_capacity(pairs.len() * 5);
    for (i, p) in pairs.iter().enumerate() {
        params.push(SqlValue::I64(i as i64));
        params.push(SqlValue::String(p.doc_id.clone()));
        params.push(SqlValue::String(p.user_id.clone()));
        params.push(SqlValue::String(serde_json::json!(p.groups).to_string()));
        params.push(SqlValue::String(serde_json::json!(p.projects).to_string()));
    }
    let subject = "((s.subject_type = 'user' AND s.subject_id = q.user_id) \
         OR s.subject_type = 'org' \
         OR (s.subject_type = 'group' AND s.subject_id IN (SELECT value FROM json_each(q.groups))) \
         OR (s.subject_type = 'project' AND s.subject_id IN (SELECT value FROM json_each(q.projects))))";
    (
        format!(
            "WITH q(i, doc_id, user_id, groups, projects) AS MATERIALIZED (VALUES {}),
             grants AS MATERIALIZED (
               SELECT note_id,subject_type,subject_id,access FROM effective_note_shares
               WHERE revoked=0 AND note_id IN (SELECT doc_id FROM q)
             )
             SELECT q.i, CASE
               WHEN n.id IS NULL OR n.purged_at IS NOT NULL THEN NULL
               WHEN n.deleted_at IS NOT NULL THEN CASE WHEN n.owner_user_id = q.user_id THEN 0 END
               WHEN n.owner_user_id = q.user_id THEN 1
               ELSE MAX(CASE WHEN {subject} THEN s.access = 'write' END) END
             FROM q LEFT JOIN notes n ON n.id = q.doc_id
             LEFT JOIN grants s ON s.note_id=n.id GROUP BY q.i",
            rows.join(", ")
        ),
        params,
    )
}

fn parse_access(v: Option<&SqlValue>) -> Option<CollabAccess> {
    match v.and_then(|v| v.as_i64()) {
        Some(1) => Some(CollabAccess::Write),
        Some(0) => Some(CollabAccess::Read),
        _ => None,
    }
}

/// Access of each pair, in order. A failed read is an error, never access.
pub fn access_of(pairs: &[Pair]) -> Result<Vec<Option<CollabAccess>>, NotesError> {
    let mut out = vec![None; pairs.len()];
    for (chunk_no, chunk) in pairs.chunks(PAIRS_PER_STMT).enumerate() {
        let (sql, params) = access_stmt(chunk);
        let rows: Vec<SqlRow> =
            sql_query(&sql, &params).map_err(|e| NotesError::internal("access read", e))?;
        for r in &rows {
            let Some(i) = r.first().and_then(|v| v.as_i64()) else {
                continue;
            };
            if let Some(slot) = out.get_mut(chunk_no * PAIRS_PER_STMT + i as usize) {
                *slot = parse_access(r.get(1));
            }
        }
    }
    Ok(out)
}

fn active_members() -> Result<HashMap<String, Reader>, NotesError> {
    let users = directory_users().map_err(|e| NotesError::internal("directory", e))?;
    Ok(active_readers(users)?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect())
}

/// The questions of `input` Core may get an answer to: a user the
/// directory does not list as active is left out, which answers "none".
fn pairs_of<'a>(
    queries: impl Iterator<Item = (&'a str, &'a str)>,
    members: &HashMap<String, Reader>,
) -> Vec<Pair> {
    queries
        .filter_map(|(doc_id, user_id)| {
            let member = members.get(user_id)?;
            Some(Pair {
                doc_id: doc_id.to_string(),
                user_id: user_id.to_string(),
                groups: member.groups.clone(),
                projects: member.projects.clone(),
            })
        })
        .collect()
}

/// Export `on_collab_access`: the current access of every queried pair. Any
/// failure answers nothing, which Core reads as no access.
pub fn answer(input: &CollabAccessInput) -> CollabAccessOutput {
    if input.store != crate::index::COLLAB_STORE || input.queries.is_empty() {
        return CollabAccessOutput {
            answers: Vec::new(),
        };
    }
    let queries = input
        .queries
        .iter()
        .map(|q| (q.doc_id.as_str(), q.user_id.as_str()));
    match answer_pairs(queries) {
        Ok((pairs, access)) => CollabAccessOutput {
            answers: pairs
                .into_iter()
                .zip(access)
                .map(|(p, access)| CollabAccessAnswer {
                    doc_id: p.doc_id,
                    user_id: p.user_id,
                    access,
                })
                .collect(),
        },
        Err(e) => {
            log::warn(&format!(
                "notes: collab access ({} pairs) refused: {}",
                input.queries.len(),
                e.log_text()
            ));
            CollabAccessOutput {
                answers: Vec::new(),
            }
        }
    }
}

pub(crate) fn answer_pairs<'a>(
    queries: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<(Vec<Pair>, Vec<Option<CollabAccess>>), NotesError> {
    let members = active_members()?;
    let pairs = pairs_of(queries, &members);
    let access = access_of(&pairs)?;
    Ok((pairs, access))
}

/// Export `on_file_access`: an attachment's scope is its note, so whoever
/// may read the note may read its attachments. Any failure answers nothing.
pub fn answer_files(input: &FileAccessInput) -> FileAccessOutput {
    if input.store != crate::index::ATTACHMENTS_STORE || input.queries.is_empty() {
        return FileAccessOutput {
            answers: Vec::new(),
        };
    }
    let queries = input
        .queries
        .iter()
        .map(|q| (q.scope_id.as_str(), q.user_id.as_str()));
    match answer_pairs(queries) {
        Ok((pairs, access)) => FileAccessOutput {
            answers: pairs
                .into_iter()
                .zip(access)
                .map(|(p, access)| FileAccessAnswer {
                    scope_id: p.doc_id,
                    user_id: p.user_id,
                    access: access.map(|_| FileAccess::Read),
                })
                .collect(),
        },
        Err(e) => {
            log::warn(&format!(
                "notes: file access ({} pairs) refused: {}",
                input.queries.len(),
                e.log_text()
            ));
            FileAccessOutput {
                answers: Vec::new(),
            }
        }
    }
}

pub(crate) type Access = BTreeMap<String, BTreeMap<String, Option<CollabAccess>>>;

fn apply_grants(
    out: &mut Access,
    rows: &[SqlRow],
    directory: &[Reader],
    owner: &str,
) -> Result<(), NotesError> {
    for row in rows {
        let [SqlValue::String(id), SqlValue::String(kind), SqlValue::String(subject), value] =
            row.as_slice()
        else {
            return Err(NotesError::internal("shared access", "invalid grant"));
        };
        let role = parse_access(Some(value))
            .ok_or_else(|| NotesError::internal("shared access", "invalid role"))?;
        let readers = out.get_mut(id).ok_or(NotesError::NotFound)?;
        for user in directory {
            if user.id != owner && user.matches(kind, subject) {
                let current = readers.entry(user.id.clone()).or_default();
                if current.is_none() || role == CollabAccess::Write {
                    *current = Some(role);
                }
            }
        }
    }
    Ok(())
}

/// Read the directory once and the granted subjects in batches. A folder
/// containing 1000 private notes needs no user–document cross product.
pub fn snapshots(doc_ids: &[String], owner: &str) -> Result<Access, NotesError> {
    let mut out: Access = doc_ids
        .iter()
        .cloned()
        .map(|id| (id, BTreeMap::new()))
        .collect();
    if doc_ids.is_empty() {
        return Ok(out);
    }
    let directory =
        active_readers(directory_users().map_err(|e| NotesError::internal("directory", e))?)?;
    for page in doc_ids.chunks(PAIRS_PER_STMT) {
        let (sql, params) = crate::links::shares_stmt(page);
        let rows =
            sql_query(&sql, &params).map_err(|e| NotesError::internal("shared access", e))?;
        apply_grants(&mut out, &rows, &directory, owner)?;
    }
    Ok(out)
}

/// Users whose access went down between two snapshots: read lost, or write
/// turned into read. Pure - unit-tested.
pub fn lowered(
    before: &BTreeMap<String, Option<CollabAccess>>,
    after: &BTreeMap<String, Option<CollabAccess>>,
) -> Vec<String> {
    let rank = |a: Option<&Option<CollabAccess>>| match a.copied().flatten() {
        Some(CollabAccess::Write) => 2,
        Some(CollabAccess::Read) => 1,
        None => 0,
    };
    before
        .keys()
        .filter(|u| rank(after.get(*u)) < rank(before.get(*u)))
        .cloned()
        .collect()
}

/// Closes the open handles of `doc_id` held by users whose access went down.
/// Their editors close; reopening gets what the user may do now. Every
/// user is tried; the first failure is returned.
pub fn revoke_lowered(
    doc_id: &str,
    before: &BTreeMap<String, Option<CollabAccess>>,
    after: &BTreeMap<String, Option<CollabAccess>>,
) -> Result<(), NotesError> {
    let mut outcome = Ok(());
    for user in lowered(before, after) {
        outcome = outcome.and(revoke_user(doc_id, &user));
    }
    outcome
}

/// Closes the open handles of `doc_id` held by `user`. A failed call is an
/// error: the handles and their attachment grants may still be live.
pub fn revoke_user(doc_id: &str, user: &str) -> Result<(), NotesError> {
    collab_revoke(doc_id, Some(user))
        .map(|_| ())
        .map_err(|e| NotesError::internal("collab revoke", format!("{e:?}")))
}

/// A lost grant may still be covered by another share. The caller
/// checks the strongest remaining access before closing a live handle.
pub fn shared_with_stmt(
    user: &str,
    groups: &[String],
    projects: &[String],
    everything: bool,
) -> (String, Vec<SqlValue>) {
    (
        "SELECT DISTINCT n.id FROM notes n JOIN effective_note_shares s ON s.note_id=n.id
         WHERE n.owner_user_id<>?1 AND n.purged_at IS NULL AND s.revoked=0 AND (
            (s.subject_type='group' AND s.subject_id IN (SELECT value FROM json_each(?2)))
            OR (s.subject_type='project' AND s.subject_id IN (SELECT value FROM json_each(?3)))
            OR (?4 AND ((s.subject_type='user' AND s.subject_id=?1) OR s.subject_type='org'))
         )"
        .into(),
        vec![
            SqlValue::String(user.to_string()),
            SqlValue::String(serde_json::json!(groups).to_string()),
            SqlValue::String(serde_json::json!(projects).to_string()),
            SqlValue::I64(everything as i64),
        ],
    )
}

pub fn revoke_shrunk(before: &Member, now: Option<&Member>) -> Result<(), NotesError> {
    let user = &before.user_id;
    let lost = |ids: &[String], current: Option<&[String]>| {
        ids.iter()
            .filter(|id| current.is_none_or(|current| !current.contains(id)))
            .cloned()
            .collect::<Vec<_>>()
    };
    let groups = lost(&before.groups, now.map(|m| m.groups.as_slice()));
    let projects = lost(&before.projects, now.map(|m| m.projects.as_slice()));
    let (sql, params) = shared_with_stmt(user, &groups, &projects, now.is_none());
    let notes = match sql_query(&sql, &params) {
        Ok(rows) => rows,
        Err(e) => {
            log::warn(&format!("notes: shrunk access not read: {e}"));
            return revoke_foreign(user);
        }
    };
    let pairs: Vec<Pair> = notes
        .iter()
        .filter_map(|r| r.first()?.as_str())
        .map(|id| Pair {
            doc_id: id.to_string(),
            user_id: user.to_string(),
            groups: now.map(|m| m.groups.clone()).unwrap_or_default(),
            projects: now.map(|m| m.projects.clone()).unwrap_or_default(),
        })
        .collect();
    let access = match now {
        // Unread access closes the handles: they reopen with what is left.
        Some(_) => access_of(&pairs).unwrap_or_else(|e| {
            log::warn(&format!("notes: shrunk access not read: {}", e.log_text()));
            vec![None; pairs.len()]
        }),
        None => vec![None; pairs.len()],
    };
    let mut outcome = Ok(());
    for (p, a) in pairs.iter().zip(access) {
        if a != Some(CollabAccess::Write) {
            outcome = outcome.and(revoke_user(&p.doc_id, user));
        }
    }
    outcome
}

/// Closes the handles `user` holds on every live note someone else owns -
/// the fail-closed answer when what they lost cannot be worked out. Their
/// own notes stay open: a membership never grants their owner anything.
fn revoke_foreign(user: &str) -> Result<(), NotesError> {
    let rows = sql_query(
        "SELECT id FROM notes WHERE owner_user_id <> ? AND purged_at IS NULL",
        &[SqlValue::String(user.to_string())],
    )
    .map_err(|e| NotesError::internal("shrunk access", e))?;
    let mut outcome = Ok(());
    for id in rows.iter().filter_map(|r| r.first()?.as_str()) {
        outcome = outcome.and(revoke_user(id, user));
    }
    outcome
}

/// Closes every open handle of `doc_id` (trash, purge, a share change whose
/// effect could not be read): a write handle must not keep writing into a
/// note no longer writable.
pub fn revoke_all(doc_id: &str) {
    if let Err(e) = collab_revoke(doc_id, None) {
        log::warn(&format!("notes: collab revoke failed: {e:?}"));
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    fn pair(doc: &str, user: &str, groups: &[&str]) -> Pair {
        Pair {
            doc_id: doc.into(),
            user_id: user.into(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
            projects: Vec::new(),
        }
    }

    fn answers(conn: &rusqlite::Connection, pairs: &[Pair]) -> Vec<Option<i64>> {
        let rows = testdb::rows(conn, &access_stmt(pairs));
        let mut out = vec![None; pairs.len()];
        for r in rows {
            out[r[0].as_i64().unwrap() as usize] = r[1].as_i64();
        }
        out
    }

    /// The export answers every pair from one statement: a non-reader gets
    /// nothing, a read share stays read, a trashed note is read-only even to
    /// its owner, while all other readers, including writers, lose access.
    #[test]
    fn access_follows_the_acl_and_the_trash_is_read_only() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "live", "owner", "T", "x");
        testdb::insert_note(&conn, "binned", "owner", "T", "x");
        testdb::insert_note(&conn, "gone", "owner", "T", "x");
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, revoked, \
               created_by, created_at) VALUES \
               ('live', 'user', 'reader', 'read', 0, 'owner', 1), \
               ('live', 'group', 'g1', 'write', 0, 'owner', 1), \
               ('live', 'user', 'revoked', 'write', 1, 'owner', 1), \
               ('binned', 'group', 'g1', 'write', 0, 'owner', 1); \
             UPDATE notes SET deleted_at = 5 WHERE id IN ('binned', 'gone'); \
             UPDATE notes SET purged_at = 6 WHERE id = 'gone';",
        )
        .unwrap();
        let got = answers(
            &conn,
            &[
                pair("live", "owner", &[]),
                pair("live", "reader", &[]),
                pair("live", "writer", &["g1"]),
                pair("live", "stranger", &["g2"]),
                pair("live", "revoked", &[]),
                pair("binned", "owner", &[]),
                pair("binned", "writer", &["g1"]),
                pair("binned", "stranger", &[]),
                pair("gone", "owner", &[]),
                pair("missing", "owner", &[]),
            ],
        );
        assert_eq!(
            got,
            vec![
                Some(1),
                Some(0),
                Some(1),
                None,
                None,
                Some(0),
                None,
                None,
                None,
                None
            ]
        );
    }

    #[test]
    fn inherited_project_write_does_not_replace_a_direct_read_grant() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "note", "owner", "title", "body");
        conn.execute_batch(
            "INSERT INTO folders (id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('root','org','owner',NULL,'root','a',1,1),('sub','org','owner','root','sub','a',1,1);
             UPDATE notes SET folder_id='sub' WHERE id='note';
             INSERT INTO note_shares(note_id,subject_type,subject_id,access,created_by,created_at)
             VALUES ('note','user','reader','read','owner',1);
             INSERT INTO folder_shares(folder_id,subject_type,subject_id,access,created_by,created_at,revoked,share_ms,share_by,[grant])
             VALUES ('root','project','same-id','write','owner',1,0,1,'node',X'01');",
        ).unwrap();
        let mut reader = pair("note", "reader", &[]);
        reader.projects.push("same-id".into());
        let readers = [reader, pair("note", "stranger", &["same-id"])];
        assert_eq!(answers(&conn, &readers), vec![Some(1), None]);
        let touched = shared_with_stmt("reader", &[], &["same-id".into()], false);
        assert_eq!(testdb::rows(&conn, &touched).len(), 1);
        conn.execute(
            "UPDATE folder_shares SET revoked=1,[grant]=NULL,share_ms=2",
            [],
        )
        .unwrap();
        assert_eq!(answers(&conn, &readers), vec![Some(0), None]);
        assert!(testdb::rows(&conn, &touched).is_empty());
    }

    #[test]
    fn a_lowered_access_is_revoked() {
        let snap = |v: &[(&str, Option<CollabAccess>)]| -> BTreeMap<String, Option<CollabAccess>> {
            v.iter().map(|(u, a)| (u.to_string(), *a)).collect()
        };
        let before = snap(&[
            ("w", Some(CollabAccess::Write)),
            ("r", Some(CollabAccess::Read)),
            ("same", Some(CollabAccess::Write)),
            ("none", None),
        ]);
        let after = snap(&[
            ("w", Some(CollabAccess::Read)),
            ("r", None),
            ("same", Some(CollabAccess::Write)),
            ("none", Some(CollabAccess::Read)),
        ]);
        assert_eq!(lowered(&before, &after), vec!["r", "w"]);
    }
}

#[cfg(test)]
mod scenarios;
