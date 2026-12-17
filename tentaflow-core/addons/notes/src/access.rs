// =============================================================================
// File: addons/notes/src/access.rs
// Purpose: who may read or write a note's document, for many (note, user)
//          pairs at once: Core's export `on_collab_access` (asked after a
//          replicated write that may change access), its export
//          `on_file_access` (may a user read a note's attachments: anyone
//          who may read the note) and the revocations
//          the addon makes itself after a local write (share change, trash,
//          purge, shrunk group membership). The same ACL as every read and
//          write path: owner, or a live share to the user, one of their
//          groups or the organization; write needs a write share. A note in
//          the trash is read-only for everyone who could read it (a live
//          room never writes into a trashed note); a purged or missing note,
//          an inactive or unknown-to-Core user give no access (fail closed).
// Example: let reply = access::answer(&input);
//          access::revoke_lost(note_id, &before, &after);
// =============================================================================

use std::collections::{BTreeMap, HashMap};

use tentaflow_addon_sdk::{
    collab_revoke, directory_users, log, sql_query, CollabAccess, CollabAccessAnswer,
    CollabAccessInput, CollabAccessOutput, FileAccess, FileAccessAnswer, FileAccessInput,
    FileAccessOutput, SqlRow, SqlValue,
};

use crate::errors::NotesError;

/// Pairs answered per statement (four parameters each).
const PAIRS_PER_STMT: usize = 200;

/// One question: may `user_id`, member of `groups`, open `doc_id`?
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub doc_id: String,
    pub user_id: String,
    pub groups: Vec<String>,
}

/// Access of every pair in one statement; row `i` answers `pairs[i]`
/// (columns: index, access as 1 write / 0 read / NULL none). Pure - tested
/// on SQLite.
pub fn access_stmt(pairs: &[Pair]) -> (String, Vec<SqlValue>) {
    let rows: Vec<&str> = pairs.iter().map(|_| "(?, ?, ?, ?)").collect();
    let mut params = Vec::with_capacity(pairs.len() * 4);
    for (i, p) in pairs.iter().enumerate() {
        params.push(SqlValue::I64(i as i64));
        params.push(SqlValue::String(p.doc_id.clone()));
        params.push(SqlValue::String(p.user_id.clone()));
        params.push(SqlValue::String(serde_json::json!(p.groups).to_string()));
    }
    let subject = "((s.subject_type = 'user' AND s.subject_id = q.user_id) \
         OR s.subject_type = 'org' \
         OR (s.subject_type = 'group' AND s.subject_id IN (SELECT value FROM json_each(q.groups))))";
    (
        format!(
            "WITH q(i, doc_id, user_id, groups) AS (VALUES {}) \
             SELECT q.i, CASE \
               WHEN n.id IS NULL OR n.purged_at IS NOT NULL THEN NULL \
               WHEN n.owner_user_id = q.user_id OR EXISTS (SELECT 1 FROM note_shares s \
                    WHERE s.note_id = n.id AND s.revoked = 0 AND s.access = 'write' AND {subject}) \
                 THEN CASE WHEN n.deleted_at IS NULL THEN 1 ELSE 0 END \
               WHEN EXISTS (SELECT 1 FROM note_shares s \
                    WHERE s.note_id = n.id AND s.revoked = 0 AND {subject}) THEN 0 \
               ELSE NULL END \
             FROM q LEFT JOIN notes n ON n.id = q.doc_id",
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

/// Group ids of the active directory users, from one directory read.
fn active_members() -> Result<HashMap<String, Vec<String>>, NotesError> {
    let users =
        directory_users().map_err(|e| NotesError::internal("directory", format!("{e:?}")))?;
    Ok(users
        .into_iter()
        .filter(|u| u.is_active)
        .map(|u| (u.id, u.groups))
        .collect())
}

/// The questions of `input` Core may get an answer to: a user the
/// directory does not list as active is left out, which answers "none".
fn pairs_of<'a>(
    queries: impl Iterator<Item = (&'a str, &'a str)>,
    members: &HashMap<String, Vec<String>>,
) -> Vec<Pair> {
    queries
        .filter_map(|(doc_id, user_id)| {
            let groups = members.get(user_id)?;
            Some(Pair {
                doc_id: doc_id.to_string(),
                user_id: user_id.to_string(),
                groups: groups.clone(),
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

/// Access of the active users who could have `doc_id` open: everyone but
/// the owner (whose access only the trash changes, see [`revoke_all`]).
pub fn snapshot(
    doc_id: &str,
    owner: &str,
) -> Result<BTreeMap<String, Option<CollabAccess>>, NotesError> {
    let members = active_members()?;
    let pairs: Vec<Pair> = members
        .into_iter()
        .filter(|(id, _)| id != owner)
        .map(|(user_id, groups)| Pair {
            doc_id: doc_id.to_string(),
            user_id,
            groups,
        })
        .collect();
    let access = access_of(&pairs)?;
    Ok(pairs.into_iter().map(|p| p.user_id).zip(access).collect())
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

/// Live notes another user shared with `groups` or (when the whole
/// membership is gone) with the user or the organization. Pure - tested on
/// SQLite.
pub fn shared_with_stmt(
    user: &str,
    groups: &[String],
    everything: bool,
) -> (String, Vec<SqlValue>) {
    let mut params = vec![SqlValue::String(user.to_string())];
    params.extend(groups.iter().map(|g| SqlValue::String(g.clone())));
    let mut subject = format!(
        "(s.subject_type = 'group' AND s.subject_id IN ({}))",
        crate::db::placeholders(groups.len())
    );
    if groups.is_empty() {
        subject = "0".into();
    }
    if everything {
        params.push(SqlValue::String(user.to_string()));
        subject = format!(
            "({subject} OR (s.subject_type = 'user' AND s.subject_id = ?) OR s.subject_type = 'org')"
        );
    }
    (
        format!(
            "SELECT DISTINCT n.id FROM notes n JOIN note_shares s ON s.note_id = n.id \
             WHERE n.owner_user_id <> ? AND n.purged_at IS NULL AND s.revoked = 0 AND {subject}"
        ),
        params,
    )
}

/// A user's membership shrank (`now` = their groups, `None` = no longer
/// active): closes their handles of notes they could reach through what
/// they lost and may no longer write. A handle that stays readable is
/// closed too and reopens read-only; this runs rarely. When the notes
/// cannot be read, every handle of the user on a note they do not own is
/// closed instead. `Err` when even that list is unreadable or a revoke
/// failed, so the caller keeps the change for its next pass.
pub fn revoke_shrunk(
    user: &str,
    before: &[String],
    now: Option<&[String]>,
) -> Result<(), NotesError> {
    let lost: Vec<String> = match now {
        Some(groups) => before
            .iter()
            .filter(|g| !groups.contains(g))
            .cloned()
            .collect(),
        None => before.to_vec(),
    };
    let (sql, params) = shared_with_stmt(user, &lost, now.is_none());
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
            groups: now.map(<[String]>::to_vec).unwrap_or_default(),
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
    /// its owner and writers, a purged or missing note gives nothing.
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
                Some(0),
                None,
                None,
                None
            ]
        );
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
