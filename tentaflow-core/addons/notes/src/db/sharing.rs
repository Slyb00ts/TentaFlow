// ============ File: sharing.rs - Authorize and commit note and folder permissions ============

use super::{
    directory_id_sets, lww_stmt, next_stamp, now_unix_ms, opt_text, partition_stale_shares,
    props_guard_stmt, run_transaction, share_diff_stmts, validate_share_entries, LwwPart,
    NotesError, ShareEntry, SqlValue, UserCtx,
};
use crate::index::COLLAB_STORE;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use tentaflow_addon_sdk::{
    knowledge_audit, knowledge_project_readers, knowledge_share_apply, knowledge_share_grant, log,
    projects_for_user, sql_query, sql_query_one, KnowledgeAuditKind, KnowledgeEvidence,
    KnowledgeProjectProof,
};

/// A link discloses a project label to readers who already have both
/// permissions. Only a separate share can add readers to a note.
pub enum ProjectRelation {
    Share,
    Link,
}

// A proof establishes permission to ask Core for a project's audience.
// Different grants for the same project may be signed by different nodes.
fn project_proofs_stmt(
    relation: &ProjectRelation,
    after: (&str, &str, bool),
    retry_project: bool,
) -> (String, Vec<SqlValue>) {
    let source = match relation {
        ProjectRelation::Link =>
            "SELECT project_id,id,owner_user_id,project_ms,project_grant,NULL
             FROM notes WHERE project_id IS NOT NULL AND project_grant IS NOT NULL
             AND purged_at IS NULL",
        ProjectRelation::Share =>
            "SELECT s.subject_id,n.id,n.owner_user_id,s.share_ms,s.[grant],NULL
             FROM note_shares s JOIN notes n ON n.id=s.note_id AND n.owner_user_id=s.created_by
             WHERE s.subject_type='project' AND s.revoked=0 AND s.[grant] IS NOT NULL
               AND n.purged_at IS NULL
             UNION ALL
             SELECT s.subject_id,f.id,f.owner_user_id,s.share_ms,s.[grant],s.folder_id
             FROM folder_shares s JOIN folders f ON f.id=s.folder_id AND f.owner_user_id=s.created_by
             WHERE s.subject_type='project' AND s.revoked=0 AND f.deleted_at IS NULL",
    };
    (
        format!(
            "WITH candidates(project,doc,owner,stamp,proof,folder) AS ({source})
             SELECT * FROM candidates WHERE project>?1
              OR (?2 AND project=?1 AND (doc,folder IS NOT NULL)>(?3,?4))
             ORDER BY project,doc,folder IS NOT NULL LIMIT 64"
        ),
        vec![
            SqlValue::String(after.0.into()),
            SqlValue::I64(i64::from(retry_project)),
            SqlValue::String(after.1.into()),
            SqlValue::I64(i64::from(after.2)),
        ],
    )
}

pub fn project_members(
    relation: ProjectRelation,
) -> Result<HashMap<String, Vec<String>>, NotesError> {
    let kind = match relation {
        ProjectRelation::Share => 4,
        ProjectRelation::Link => 5,
    };
    let mut members = HashMap::<String, Vec<String>>::new();
    let mut after = (String::new(), String::new(), false);
    let mut retry_project = false;
    loop {
        let (sql, params) =
            project_proofs_stmt(&relation, (&after.0, &after.1, after.2), retry_project);
        let rows =
            sql_query(&sql, &params).map_err(|e| NotesError::internal("project grants", e))?;
        let Some(last) = rows.last() else { break };
        after = (
            last.first()
                .and_then(SqlValue::as_str)
                .ok_or(NotesError::ShareProject)?
                .into(),
            last.get(1)
                .and_then(SqlValue::as_str)
                .ok_or(NotesError::ShareProject)?
                .into(),
            last.get(5).and_then(SqlValue::as_str).is_some(),
        );
        let mut pending = std::collections::BTreeMap::<String, Vec<KnowledgeProjectProof>>::new();
        for row in rows.iter().rev() {
            let Some(SqlValue::Bytes(grant)) = row.get(4) else {
                continue;
            };
            let project = row
                .first()
                .and_then(SqlValue::as_str)
                .ok_or(NotesError::ShareProject)?;
            pending
                .entry(project.to_owned())
                .or_default()
                .push(KnowledgeProjectProof {
                    doc_id: row
                        .get(1)
                        .and_then(SqlValue::as_str)
                        .ok_or(NotesError::ShareProject)?
                        .into(),
                    owner: row
                        .get(2)
                        .and_then(SqlValue::as_str)
                        .ok_or(NotesError::ShareProject)?
                        .into(),
                    evidence: KnowledgeEvidence {
                        subject_kind: kind,
                        subject_id: project.into(),
                        stamp_ms: row
                            .get(3)
                            .and_then(SqlValue::as_i64)
                            .ok_or(NotesError::ShareProject)?,
                        grant: grant.clone(),
                        collection_id: row.get(5).and_then(SqlValue::as_str).map(str::to_owned),
                    },
                });
        }
        // Try one document per project at a time. Once the audience is
        // known, skip the rest, including later pages of that project.
        let mut resolved = BTreeSet::new();
        while !pending.is_empty() {
            let proofs = pending
                .values_mut()
                .filter_map(Vec::pop)
                .take(32)
                .collect::<Vec<_>>();
            let ids = proofs
                .iter()
                .map(|p| p.evidence.subject_id.clone())
                .collect::<Vec<_>>();
            let lists = match knowledge_project_readers(COLLAB_STORE, proofs) {
                Ok(lists) => lists,
                Err(tentaflow_addon_sdk::AbiError::Permission) => return Ok(HashMap::new()),
                Err(e) => return Err(NotesError::internal("project readers", e)),
            };
            if lists.len() != ids.len() {
                return Err(NotesError::internal(
                    "project readers",
                    "invalid result length",
                ));
            }
            for (project, users) in ids.into_iter().zip(lists) {
                if !users.is_empty() {
                    resolved.insert(project.clone());
                }
                for user in users {
                    members.entry(user).or_default().push(project.clone());
                }
            }
            pending.retain(|project, proofs| !proofs.is_empty() && !resolved.contains(project));
        }
        if rows.len() < 64 {
            break;
        }
        retry_project = !resolved.contains(&after.0);
    }
    Ok(members)
}

pub struct ShareSnapshot {
    pub title: String,
    pub direct: Vec<ShareEntry>,
    pub inherited: Vec<ShareEntry>,
    pub revision: String,
    pub reconfirm: bool,
}

struct DirectShares {
    title: String,
    state: String,
    revision: String,
    grants: Vec<ShareEntry>,
    unsigned: BTreeSet<(String, String)>,
    latest: i64,
}

fn direct_shares(
    ctx: &UserCtx,
    kind: &str,
    id: &str,
    projects: &[String],
) -> Result<DirectShares, NotesError> {
    let row = sql_query_one(
        "SELECT title,state FROM note_share_revisions WHERE kind=? AND id=? AND owner=?",
        &[
            SqlValue::String(kind.into()),
            SqlValue::String(id.into()),
            SqlValue::String(ctx.user_id.clone()),
        ],
    )
    .map_err(|e| NotesError::internal("share revision", e))?
    .ok_or(NotesError::NotFound)?;
    let title = row
        .first()
        .and_then(SqlValue::as_str)
        .unwrap_or_default()
        .into();
    let state = row
        .get(1)
        .and_then(SqlValue::as_str)
        .ok_or(NotesError::NotFound)?
        .to_owned();
    let stored: Vec<(String, String, String, i64, i64, String, i64)> =
        serde_json::from_str(&state).map_err(|e| NotesError::internal("share revision", e))?;
    let mut revision = Sha256::new();
    revision.update(state.as_bytes());
    let mut grants = Vec::new();
    let mut unsigned = BTreeSet::new();
    let mut latest = 0;
    for (subject_type, subject_id, access, revoked, ms, _, signed) in stored {
        latest = latest.max(ms);
        if revoked != 0 {
            continue;
        }
        // Losing a project must not turn a save into a revocation. Include
        // membership in the revision so an open draft cannot change meaning.
        if subject_type == "project" {
            let visible = projects.contains(&subject_id);
            revision.update([u8::from(visible)]);
            if !visible {
                continue;
            }
        }
        if signed == 0 {
            unsigned.insert((subject_type.clone(), subject_id.clone()));
        }
        grants.push(ShareEntry {
            subject_type,
            subject_id,
            access,
        });
    }
    Ok(DirectShares {
        title,
        state,
        revision: hex::encode(revision.finalize()),
        grants,
        unsigned,
        latest,
    })
}

fn project_ids() -> Vec<String> {
    projects_for_user()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.id)
        .collect()
}

fn inherited_sql(folder: bool) -> &'static str {
    if folder {
        "WITH RECURSIVE ancestors(id) AS (
           SELECT parent_id FROM folders WHERE id=?1 AND owner_user_id=?2 AND deleted_at IS NULL
           UNION SELECT f.parent_id FROM folders f JOIN ancestors a ON f.id=a.id
             WHERE f.owner_user_id=?2 AND f.deleted_at IS NULL AND f.id<>?1
         )
         SELECT s.subject_type,s.subject_id,MAX(s.access) FROM ancestors a
           JOIN folders f ON a.id=f.id AND f.owner_user_id=?2 AND f.deleted_at IS NULL AND f.id<>?1
           JOIN folder_shares s ON s.folder_id=a.id AND s.created_by=?2 AND s.revoked=0
          GROUP BY s.subject_type,s.subject_id ORDER BY s.subject_type,s.subject_id"
    } else {
        "SELECT subject_type,subject_id,MAX(access) FROM note_inherited_shares
         WHERE note_id=?1 AND created_by=?2 GROUP BY subject_type,subject_id ORDER BY subject_type,subject_id"
    }
}

pub fn share_snapshot(ctx: &UserCtx, kind: &str, id: &str) -> Result<ShareSnapshot, NotesError> {
    let projects = project_ids();
    let shares = direct_shares(ctx, kind, id, &projects)?;
    let inherited = sql_query(
        inherited_sql(kind == "folder"),
        &[
            SqlValue::String(id.into()),
            SqlValue::String(ctx.user_id.clone()),
        ],
    )
    .map_err(|e| NotesError::internal("inherited shares", e))?
    .into_iter()
    .filter_map(|row| {
        let subject_type = row.first()?.as_str()?.to_owned();
        let subject_id = row.get(1)?.as_str()?.to_owned();
        if subject_type == "project" && !projects.contains(&subject_id) {
            return None;
        }
        Some(ShareEntry {
            subject_type,
            subject_id,
            access: row.get(2)?.as_str()?.into(),
        })
    })
    .collect();
    let (users, groups) = directory_id_sets()?;
    Ok(ShareSnapshot {
        title: shares.title,
        direct: partition_stale_shares(shares.grants, &users, &groups).0,
        inherited: partition_stale_shares(inherited, &users, &groups).0,
        revision: shares.revision,
        reconfirm: !shares.unsigned.is_empty(),
    })
}

pub(crate) fn guard_stmt(
    kind: &str,
    id: &str,
    owner: &str,
    state: &str,
) -> (String, Vec<SqlValue>) {
    (
        "INSERT INTO note_share_guard(id,kind,target,owner,state) VALUES(1,?,?,?,?)".into(),
        [kind, id, owner, state]
            .map(|s| SqlValue::String(s.into()))
            .into(),
    )
}

pub(super) const DESCENDANTS: &str = "WITH RECURSIVE tree(id) AS (
       SELECT id FROM folders WHERE id=?1 AND owner_user_id=?2 AND deleted_at IS NULL
       UNION SELECT f.id FROM tree t JOIN folders f ON t.id=f.parent_id
         WHERE f.owner_user_id=?2 AND f.deleted_at IS NULL
     ) SELECT n.id FROM tree t JOIN notes n ON n.folder_id=t.id AND n.owner_user_id=?2
       WHERE n.purged_at IS NULL AND n.deleted_at IS NULL ORDER BY n.id";

pub(crate) fn audit_changes(kind: KnowledgeAuditKind, ids: &[String]) {
    for batch in ids.chunks(64) {
        if let Err(error) = knowledge_audit(COLLAB_STORE, kind, batch) {
            log::warn(&format!("notes: audit delivery failed: {error}"));
        }
    }
}

pub fn save_shares(
    ctx: &UserCtx,
    kind: &str,
    id: &str,
    revision: &str,
    entries: &[ShareEntry],
    mut progress: impl FnMut(usize, usize),
) -> Result<(), NotesError> {
    let folder = kind == "folder";
    let projects = project_ids();
    let mut current = direct_shares(ctx, kind, id, &projects)?;
    if current.revision != revision {
        return Err(NotesError::ShareChanged);
    }
    let (users, groups) = directory_id_sets()?;
    validate_share_entries(entries, &users, &groups, &projects, &ctx.user_id)?;
    // Reconfirming an unsigned historical share mints its first proof.
    for entry in &mut current.grants {
        if current
            .unsigned
            .contains(&(entry.subject_type.clone(), entry.subject_id.clone()))
        {
            entry.access.clear();
        }
    }
    let stamp = next_stamp(now_unix_ms() as i64, &[current.latest])?;
    let mut statements = share_diff_stmts(
        folder,
        id,
        &current.grants,
        entries,
        &ctx.user_id,
        &stamp,
        |entry| {
            knowledge_share_grant(
                COLLAB_STORE,
                id,
                &entry.subject_type,
                &entry.subject_id,
                stamp.ms,
                folder,
            )
            .map_err(|e| NotesError::from_host("sign share", e))
        },
    )?;
    if statements.is_empty() {
        return Ok(());
    }
    statements.insert(0, guard_stmt(kind, id, &ctx.user_id, &current.state));
    apply_access_change(
        ctx,
        folder,
        id,
        if folder {
            KnowledgeAuditKind::FolderShare
        } else {
            KnowledgeAuditKind::DocumentShare
        },
        || {
            if let Err(e) = run_transaction(&statements) {
                if direct_shares(ctx, kind, id, &projects)?.revision != revision {
                    return Err(NotesError::ShareChanged);
                }
                return Err(e);
            }
            Ok(())
        },
        Some(&mut progress),
    )
}

/// Changing a parent can remove a grant, preserve a second path or expose
/// a note to new readers just like changing a share in the dialog.
pub(crate) fn apply_access_change(
    ctx: &UserCtx,
    folder: bool,
    id: &str,
    action: KnowledgeAuditKind,
    write: impl FnOnce() -> Result<(), NotesError>,
    mut progress: Option<&mut dyn FnMut(usize, usize)>,
) -> Result<(), NotesError> {
    let documents = if folder {
        sql_query(
            DESCENDANTS,
            &[
                SqlValue::String(id.into()),
                SqlValue::String(ctx.user_id.clone()),
            ],
        )
        .map_err(|e| NotesError::internal("shared documents", e))?
        .into_iter()
        .filter_map(|r| r.first()?.as_str().map(str::to_owned))
        .collect()
    } else {
        vec![id.to_owned()]
    };
    let before = crate::access::snapshots(&documents, &ctx.user_id)?;
    write()?;
    audit_changes(action, &[id.to_owned()]);
    let after = crate::access::snapshots(&documents, &ctx.user_id);
    let mut outcome = Ok(());
    for doc in &documents {
        match (&after, before.get(doc)) {
            (Ok(now), Some(prev)) if now.contains_key(doc) => {
                outcome = outcome.and(crate::access::revoke_lowered(doc, prev, &now[doc]));
            }
            _ => crate::access::revoke_all(doc),
        }
    }
    if let Ok(now) = &after {
        crate::share_notice::publish(ctx, &before, now);
    }
    crate::links::bump_neighbours(&documents);
    if let Some(report) = &mut progress {
        report(0, documents.len());
    }
    let mut done = 0;
    for page in documents.chunks(32) {
        if let Err(e) = knowledge_share_apply(COLLAB_STORE, page) {
            log::warn(&format!("notes: indexing after share failed: {e}"));
            outcome = outcome.and(Err(NotesError::ShareIndex));
        }
        done += page.len();
        if let Some(report) = &mut progress {
            report(done, documents.len());
        }
    }
    outcome
}

pub fn set_note_project(
    ctx: &UserCtx,
    id: &str,
    previous: &str,
    project: Option<&str>,
) -> Result<(), NotesError> {
    let row = sql_query_one(
        "SELECT project_id,project_ms,feed_seq FROM notes WHERE id=? AND owner_user_id=?
         AND deleted_at IS NULL AND purged_at IS NULL",
        &[
            SqlValue::String(id.into()),
            SqlValue::String(ctx.user_id.clone()),
        ],
    )
    .map_err(|e| NotesError::internal("note project", e))?
    .ok_or(NotesError::NotFound)?;
    let current = row.first().and_then(SqlValue::as_str);
    let projects = match projects_for_user() {
        Ok(projects) => projects,
        Err(tentaflow_addon_sdk::AbiError::Permission) if project.is_none() => Vec::new(),
        Err(_) => return Err(NotesError::ShareProject),
    };
    if project.is_some_and(|id| {
        !projects
            .iter()
            .any(|p| p.id == id && (!p.archived || project == current))
    }) {
        return Err(NotesError::ShareProject);
    }
    // The directory can lose a membership before the next note delta.
    // Compare both sides under the current visibility of the owner.
    let visible = |id: &&str| projects.iter().any(|p| p.id == *id);
    if current.filter(visible) != Some(previous).filter(visible) {
        return Err(NotesError::ShareChanged);
    }
    if project == current {
        return Ok(());
    }
    let latest = row
        .get(1)
        .and_then(SqlValue::as_i64)
        .ok_or(NotesError::NotFound)?;
    let seq = row
        .get(2)
        .and_then(SqlValue::as_i64)
        .ok_or(NotesError::NotFound)?;
    let stamp = next_stamp(now_unix_ms() as i64, &[latest])?;
    let grant = project
        .map(|p| knowledge_share_grant(COLLAB_STORE, id, "link", p, stamp.ms, false))
        .transpose()
        .map_err(|_| NotesError::ShareProject)?;
    let part = LwwPart {
        stamp: "project",
        cols: vec![
            ("project_id", opt_text(project)),
            (
                "project_grant",
                grant.map_or(SqlValue::Null, SqlValue::Bytes),
            ),
        ],
        touches: false,
    };
    run_transaction(&[
        props_guard_stmt(id, seq),
        lww_stmt("notes", id, &[part], &stamp, stamp.ms / 1000),
    ])?;
    let ids = [id.to_owned()];
    audit_changes(
        if project.is_some() {
            KnowledgeAuditKind::LinkProject
        } else {
            KnowledgeAuditKind::UnlinkProject
        },
        &ids,
    );
    knowledge_share_apply(COLLAB_STORE, &ids).map_err(|_| NotesError::ShareIndex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, testdb};

    #[test]
    fn inherited_access_follows_moves_without_revoking_direct_access() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "a", "One", "text");
        testdb::insert_note(&conn, "x", "b", "Other", "text");
        conn.execute_batch(
            "INSERT INTO folders(id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
                VALUES ('parent','org','a',NULL,'P','1',1,1),
                       ('child','org','a','parent','C','1',1,1);
             UPDATE notes SET folder_id='child';"
        ).unwrap();
        let entry = |access: &str| ShareEntry {
            subject_type: "project".into(),
            subject_id: "pr".into(),
            access: access.into(),
        };
        let stamp = |ms| db::Stamp {
            ms,
            node: "node".into(),
        };
        let signed = |_: &ShareEntry| Ok(vec![1]);
        let grant = |folder, id: &str, access: &str| {
            let kind = if folder { "folder" } else { "note" };
            let check = |state: &str| {
                let (sql, values) = guard_stmt(kind, id, "a", state);
                conn.execute(&sql, rusqlite::params_from_iter(testdb::bind(&values)))
            };
            check("[]").expect("no existing direct grants");
            let writes =
                share_diff_stmts(folder, id, &[], &[entry(access)], "a", &stamp(10), signed)
                    .unwrap();
            testdb::exec_all(&conn, &writes);
            assert!(check("[]").is_err());
            let current: String = conn
                .query_row(
                    "SELECT state FROM note_share_revisions WHERE kind=? AND id=?",
                    [kind, id],
                    |row| row.get(0),
                )
                .unwrap();
            check(&current).expect("current signed permissions");
            writes
        };
        let visible = |write: bool, projects: Vec<String>| {
            let ctx = UserCtx {
                user_id: "reader".into(),
                display_name: String::new(),
                group_ids: vec![],
                project_ids: projects,
            };
            let predicate = if write {
                db::acl_write_clause(0)
            } else {
                db::acl_read_clause(0)
            };
            conn.query_row(
                &format!("SELECT group_concat(id) FROM notes n WHERE {predicate}"),
                rusqlite::params_from_iter(testdb::bind(&db::acl_params(&ctx))),
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap()
        };
        let projects = || vec!["pr".to_owned()];
        let earlier_grant = grant(true, "parent", "write");
        assert_eq!(visible(true, projects()).as_deref(), Some("n"));
        assert_eq!(visible(false, vec![]), None);
        grant(false, "n", "read");
        let proofs = |after, retry| {
            testdb::rows(
                &conn,
                &project_proofs_stmt(&ProjectRelation::Share, after, retry),
            )
        };
        let rows = proofs(("", "", false), false);
        assert_eq!(rows.len(), 2);
        // Rejecting the first signer must leave the folder proof available.
        assert_eq!(rows[0][1].as_str(), Some("n"));
        assert_eq!(proofs(("pr", "n", false), true), rows[1..]);
        assert!(proofs(("pr", "n", false), false).is_empty());
        conn.execute_batch("UPDATE folders SET parent_id=NULL WHERE id='child';")
            .unwrap();
        assert_eq!(visible(true, projects()), None);
        assert_eq!(visible(false, projects()).as_deref(), Some("n"));
        conn.execute_batch("UPDATE folders SET parent_id='parent' WHERE id='child';")
            .unwrap();
        assert_eq!(visible(true, projects()).as_deref(), Some("n"));
        let revoke = share_diff_stmts(
            true,
            "parent",
            &[entry("write")],
            &[],
            "a",
            &stamp(11),
            signed,
        )
        .unwrap();
        testdb::exec_all(&conn, &revoke);
        // The guard belongs to the originating transaction. A late replica
        // replays the original writes, which must lose to the newer revoke.
        testdb::exec_all(&conn, &earlier_grant);
        assert_eq!(visible(true, projects()), None);
        assert_eq!(visible(false, projects()).as_deref(), Some("n"));
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                "SELECT count(*) FROM note_feed_removals
             WHERE subject_type='project' AND subject_id='pr' AND note_id='n'"
            ),
            2
        );
    }

    #[test]
    fn concurrent_grant_invalidates_the_dialog_inside_the_write_transaction() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "a", "T", "x");
        let (sql, values) = guard_stmt("note", "n", "a", "[]");
        let check = || conn.execute(&sql, rusqlite::params_from_iter(testdb::bind(&values)));
        assert!(check().is_ok());
        conn.execute_batch("UPDATE notes SET updated_at=2 WHERE id='n';")
            .unwrap();
        assert!(check().is_ok());
        conn.execute_batch(
            "INSERT INTO note_shares(note_id,subject_type,subject_id,created_by,created_at)
              VALUES('n','user','b','a',2);",
        )
        .unwrap();
        assert!(check().is_err());
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT count(*) FROM note_share_guard"),
            0
        );
    }
}
