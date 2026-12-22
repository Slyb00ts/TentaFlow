// ===== File: code_studio/repository.rs - CRUD over the Code Studio registry =====
//
// The registry lives in the main database (migration 125) and is carried by the
// Sync Ledger, so a workspace is visible from every node of the org. Only its
// OWNER node can run it; the others show it and say so.
//
// Two invariants this module enforces rather than documents:
//   1. a workspace never exists without its owner membership - both rows are
//      written in ONE transaction;
//   2. a non-member gets `Ok(None)`, never a distinguishable error, so the
//      existence of someone else's workspace does not leak.

use std::collections::HashMap;

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, OptionalExtension};

use super::models::{
    NewWorkspace, SagaStepRecord, SagaStepStatus, WorkspaceMemberRecord, WorkspaceRecord,
    WorkspaceRole, WorkspaceStatus,
};
use super::{paths, pep, session, sync_capture, workspace_db};
use crate::db::models::ConversationOwner;
use crate::db::DbPool;

fn read_err(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("code_studio db read: {e}")
}

fn write_err(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("code_studio db write: {e}")
}

const WORKSPACE_COLS: &str = "id, org_id, owner_user_id, name, slug, node_id, exec_mode, \
     container_image, egress_enforcement, repo_kind, repo_url, repo_auth_kind, secret_ref, \
     ssh_host_fingerprint, default_branch, target_branch, autonomy_ceiling, egress_policy, \
     index_enabled, quota_disk_bytes, quota_sessions, status, status_detail, created_at, updated_at";

/// Programs a new workspace may run under `core.exec` without asking anyone.
///
/// Without a seed the table starts empty, and an empty allowlist makes the
/// `autonomous` mode ask about `pwd` - a mode that asks about everything is a
/// mode nobody uses. The line is drawn where Codex draws it (`is_safe_command`)
/// and then pulled TIGHTER, because our grant grammar and its check are not the
/// same shape: `pep::Target::Program` names argv[0] and nothing else, so a
/// pattern cannot say "this program with these arguments". Only the programs
/// Codex treats as safe REGARDLESS of their arguments can be expressed here at
/// all.
///
/// Everything Codex admits conditionally is therefore absent, and each absence
/// is an argument that cannot be checked:
///   * `git` - safe for `status|log|diff|show|branch`, and a seeded `git` would
///     equally cover `git push`. Git belongs to the broker anyway (§11.1);
///   * `find` - `-exec`, `-delete` and `-fprintf` execute and write;
///   * `rg` - `--pre` runs a command per match;
///   * `base64` - `-o` writes a file;
///   * `sed` - safe only in the exact shape `sed -n <N,M>p`.
///
/// `cd` is absent for a different reason: `core.exec` runs an argv through
/// `execve`, where `cd` is a shell builtin and not a program. A command's
/// directory is `ExecRequest::cwd_rel`, so seeding it would grant nothing.
///
/// Nothing here writes, and nothing here opens a socket. An operator who wants
/// more adds it as a standing grant from the workspace's permission list
/// (`add_allowlist_entry`), which is the same table this seeds - so widening is
/// a recorded, revocable admin decision rather than an edit to this list.
const DEFAULT_EXEC_ALLOWLIST: &[&str] = &[
    "cat", "cut", "echo", "expr", "false", "grep", "head", "id", "ls", "nl", "numfmt", "paste",
    "pwd", "rev", "seq", "stat", "tac", "tail", "tr", "true", "uname", "uniq", "wc", "which",
    "whoami",
];

fn read_workspace(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceRecord> {
    Ok(WorkspaceRecord {
        id: row.get(0)?,
        org_id: row.get(1)?,
        owner_user_id: row.get(2)?,
        name: row.get(3)?,
        slug: row.get(4)?,
        node_id: row.get(5)?,
        exec_mode: row.get(6)?,
        container_image: row.get(7)?,
        egress_enforcement: row.get(8)?,
        repo_kind: row.get(9)?,
        repo_url: row.get(10)?,
        repo_auth_kind: row.get(11)?,
        secret_ref: row.get(12)?,
        ssh_host_fingerprint: row.get(13)?,
        default_branch: row.get(14)?,
        target_branch: row.get(15)?,
        autonomy_ceiling: row.get(16)?,
        egress_policy: row.get(17)?,
        index_enabled: row.get::<_, i64>(18)? != 0,
        quota_disk_bytes: row.get(19)?,
        quota_sessions: row.get(20)?,
        status: row.get(21)?,
        status_detail: row.get(22)?,
        created_at: row.get(23)?,
        updated_at: row.get(24)?,
    })
}

/// Inserts the workspace together with its owner membership in one
/// transaction. The row starts as `provisioning`: the directory, runtime
/// database and clone are the saga's job, and until it finishes the workspace
/// must not look usable.
pub fn create_workspace(db: &DbPool, new: &NewWorkspace) -> Result<WorkspaceRecord> {
    if new.exec_mode == super::models::ExecMode::Container && new.container_image.is_none() {
        return Err(anyhow!("container mode requires a container image"));
    }
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    if new.repo_kind == "local" {
        let candidate = std::path::Path::new(
            new.repo_url
                .as_deref()
                .ok_or_else(|| anyhow!("local directory missing"))?,
        );
        let mut stmt = tx.prepare("SELECT repo_url FROM code_workspaces WHERE node_id = ?1 AND repo_kind = 'local' AND status != 'deleted'")?;
        let paths = stmt.query_map([&new.node_id], |row| row.get::<_, String>(0))?;
        for path in paths {
            let path = std::path::PathBuf::from(path?);
            if candidate.starts_with(&path) || path.starts_with(candidate) {
                return Err(anyhow!(
                    "directory overlaps an existing project; grant access to that project instead"
                ));
            }
        }
    }
    tx.execute(
        "INSERT INTO code_workspaces (id, org_id, owner_user_id, name, slug, node_id, exec_mode, \
          container_image, egress_enforcement, repo_kind, repo_url, repo_auth_kind, secret_ref, \
          ssh_host_fingerprint, default_branch, target_branch, autonomy_ceiling, egress_policy, \
          index_enabled, quota_disk_bytes, quota_sessions, status, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
          ?19, ?20, ?21, 'provisioning', datetime('now'), datetime('now'))",
        params![
            new.id,
            new.org_id,
            new.owner_user_id,
            new.name,
            new.slug,
            new.node_id,
            new.exec_mode.slug(),
            new.container_image,
            new.egress_enforcement.slug(),
            new.repo_kind,
            new.repo_url,
            new.repo_auth_kind,
            new.secret_ref,
            new.ssh_host_fingerprint,
            new.default_branch,
            new.target_branch,
            new.autonomy_ceiling.slug(),
            new.egress_policy,
            i64::from(new.index_enabled),
            new.quota_disk_bytes,
            new.quota_sessions,
        ],
    )
    .map_err(write_err)?;
    tx.execute(
        "INSERT INTO code_workspace_members (workspace_id, user_id, role, added_by, added_at) \
         VALUES (?1, ?2, 'owner', ?2, datetime('now'))",
        params![new.id, new.owner_user_id],
    )
    .map_err(write_err)?;
    for program in DEFAULT_EXEC_ALLOWLIST {
        tx.execute(
            "INSERT INTO code_workspace_allowlist \
               (workspace_id, capability, pattern, created_by, created_at) \
             VALUES (?1, 'exec', ?2, ?3, datetime('now'))",
            params![new.id, program, new.owner_user_id],
        )
        .map_err(write_err)?;
        sync_capture::capture_allowlist_entry(&tx, &new.id, "exec", program)?;
    }
    // Both rows and both captures commit together: the org must never see a
    // workspace whose owner membership did not travel with it.
    sync_capture::capture_workspace(&tx, &new.id)?;
    sync_capture::capture_member(&tx, &new.id, &new.owner_user_id)?;
    tx.commit().map_err(write_err)?;
    drop(conn);

    get_workspace(db, &new.id)?.ok_or_else(|| anyhow!("workspace vanished right after insert"))
}

pub fn get_workspace(db: &DbPool, workspace_id: &str) -> Result<Option<WorkspaceRecord>> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        &format!("SELECT {WORKSPACE_COLS} FROM code_workspaces WHERE id = ?1"),
        params![workspace_id],
        read_workspace,
    )
    .optional()
    .map_err(read_err)
}

/// Batched `workspace_id -> name`; unknown ids are absent. For screens that
/// label a list of rows by workspace and would otherwise read a full workspace
/// record per row.
pub fn lookup_workspace_names(db: &DbPool, ids: &[String]) -> Result<HashMap<String, String>> {
    let conn = db.read().map_err(read_err)?;
    let mut out = HashMap::with_capacity(ids.len());
    crate::db::repository::lookup_in_chunks(
        &conn,
        ids,
        |placeholders| format!("SELECT id, name FROM code_workspaces WHERE id IN ({placeholders})"),
        |row| {
            out.insert(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
            Ok(())
        },
    )
    .map_err(read_err)?;
    Ok(out)
}

/// Returns the workspace only when the caller is a member. A non-member gets
/// `None` - the same answer as "does not exist", so probing ids reveals
/// nothing.
pub fn get_workspace_for_member(
    db: &DbPool,
    workspace_id: &str,
    user_id: &str,
) -> Result<Option<WorkspaceRecord>> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        &format!(
            "SELECT {WORKSPACE_COLS} FROM code_workspaces w \
             WHERE w.id = ?1 AND EXISTS ( \
                SELECT 1 FROM code_workspace_members m \
                WHERE m.workspace_id = w.id AND m.user_id = ?2)"
        ),
        params![workspace_id, user_id],
        read_workspace,
    )
    .optional()
    .map_err(read_err)
}

/// Workspaces the user is a member of, newest first. `deleted` rows are never
/// listed; `archived` ones are, because they stay readable.
pub fn list_workspaces_for_user(
    db: &DbPool,
    org_id: &str,
    user_id: &str,
) -> Result<Vec<WorkspaceRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {WORKSPACE_COLS} FROM code_workspaces w \
             WHERE w.org_id = ?1 AND w.status <> 'deleted' AND EXISTS ( \
                SELECT 1 FROM code_workspace_members m \
                WHERE m.workspace_id = w.id AND m.user_id = ?2) \
             ORDER BY w.created_at DESC"
        ))
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![org_id, user_id], read_workspace)
        .map_err(read_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(read_err)
}

/// Workspaces this node owns and must therefore supervise. Used at boot to
/// reconcile provisioning left unfinished by a restart.
pub fn list_workspaces_on_node(db: &DbPool, node_id: &str) -> Result<Vec<WorkspaceRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {WORKSPACE_COLS} FROM code_workspaces \
             WHERE node_id = ?1 AND status NOT IN ('deleted','archived') \
             ORDER BY created_at"
        ))
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![node_id], read_workspace)
        .map_err(read_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(read_err)
}

/// Conversations of the sessions whose workspace database is on this node, as
/// (conversation, owner). They were stored before `conversation_messages`
/// recorded whose they are, and only the workspace says who opened a session.
pub(crate) fn conversation_owners(db: &DbPool) -> Result<Vec<(String, ConversationOwner)>> {
    let workspaces: Vec<(String, String)> = {
        let conn = db.read().map_err(read_err)?;
        let mut stmt = conn
            .prepare("SELECT id, org_id FROM code_workspaces WHERE org_id <> ''")
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(read_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(read_err)?
    };
    let mut owners = Vec::new();
    for (workspace_id, org_id) in workspaces {
        // The registry is replicated, the database is only on the owner node.
        if !paths::workspace_db_path(&workspace_id)?.is_file() {
            continue;
        }
        let sessions = workspace_db::open(&workspace_id)
            .and_then(|pool| session::session_owners(&pool))
            .with_context(|| format!("sessions of workspace {workspace_id}"))?;
        owners.extend(sessions.into_iter().map(|(session_id, user_id)| {
            (
                session::conversation_key(&session_id),
                ConversationOwner::user(&org_id, &user_id),
            )
        }));
    }
    Ok(owners)
}

/// Moves the workspace to a new status. `status_detail` carries the reason for
/// `error` and is cleared on every other transition, so a stale failure message
/// cannot outlive the failure.
pub fn set_status(
    db: &DbPool,
    workspace_id: &str,
    status: WorkspaceStatus,
    detail: Option<&str>,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let changed = tx
        .execute(
            // A deleted row stays as the tombstone sync carries to other nodes,
            // but it must not hold the (org, owner, slug) key: the owner may
            // create a workspace under the same name again.
            "UPDATE code_workspaces SET status = ?2, status_detail = ?3, \
             slug = CASE WHEN ?2 = 'deleted' THEN 'deleted-' || id ELSE slug END, \
             updated_at = datetime('now') WHERE id = ?1",
            params![
                workspace_id,
                status.slug(),
                if status == WorkspaceStatus::Error {
                    detail
                } else {
                    None
                }
            ],
        )
        .map_err(write_err)?;
    if changed == 0 {
        return Err(anyhow!("workspace not found"));
    }
    // The status is what a node that cannot run the workspace shows instead of
    // it, so 'error' and 'archived' have to reach the whole org.
    sync_capture::capture_workspace(&tx, workspace_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Records the branch names discovered by the clone. Kept separate from the
/// creation payload because the caller cannot know them before the repository
/// is fetched.
pub fn set_branches(
    db: &DbPool,
    workspace_id: &str,
    default_branch: &str,
    target_branch: &str,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "UPDATE code_workspaces SET default_branch = ?2, target_branch = ?3, \
         updated_at = datetime('now') WHERE id = ?1",
        params![workspace_id, default_branch, target_branch],
    )
    .map_err(write_err)?;
    sync_capture::capture_workspace(&tx, workspace_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

// =============================================================================
// Members and creator grants
// =============================================================================

pub fn role_of(db: &DbPool, workspace_id: &str, user_id: &str) -> Result<Option<WorkspaceRole>> {
    let member: Option<(String, String)> = {
        let conn = db.read().map_err(read_err)?;
        conn.query_row(
            "SELECT role, added_by FROM code_workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
            params![workspace_id, user_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(read_err)?
    };
    let Some((role, added_by)) = member else {
        return Ok(None);
    };
    let Some(role) = WorkspaceRole::from_slug(&role) else {
        return Ok(None);
    };
    super::project_link::current_mirror_role(db, workspace_id, user_id, &added_by, role)
}
pub fn list_members(db: &DbPool, workspace_id: &str) -> Result<Vec<WorkspaceMemberRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT workspace_id, user_id, role, added_by, added_at \
             FROM code_workspace_members WHERE workspace_id = ?1 ORDER BY added_at",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![workspace_id], |row| {
            Ok(WorkspaceMemberRecord {
                workspace_id: row.get(0)?,
                user_id: row.get(1)?,
                role: row.get(2)?,
                added_by: row.get(3)?,
                added_at: row.get(4)?,
            })
        })
        .map_err(read_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(read_err)
}

pub fn upsert_member(
    db: &DbPool,
    workspace_id: &str,
    user_id: &str,
    role: WorkspaceRole,
    added_by: &str,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "INSERT INTO code_workspace_members (workspace_id, user_id, role, added_by, added_at) \
         VALUES (?1, ?2, ?3, ?4, datetime('now')) \
         ON CONFLICT(workspace_id, user_id) DO UPDATE SET role = excluded.role, added_by = excluded.added_by",
        params![workspace_id, user_id, role.slug(), added_by],
    )
    .map_err(write_err)?;
    sync_capture::capture_member(&tx, workspace_id, user_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Removes a member. The last owner cannot be removed - a workspace without an
/// owner would be unreachable for everyone, including an administrator.
pub fn remove_member(db: &DbPool, workspace_id: &str, user_id: &str) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let owners: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM code_workspace_members \
             WHERE workspace_id = ?1 AND role = 'owner'",
            params![workspace_id],
            |row| row.get(0),
        )
        .map_err(read_err)?;
    let is_owner: bool = tx
        .query_row(
            "SELECT role FROM code_workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
            params![workspace_id, user_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(read_err)?
        .is_some_and(|role| role == "owner");
    if is_owner && owners <= 1 {
        return Err(anyhow!("a workspace cannot lose its last owner"));
    }
    tx.execute(
        "DELETE FROM code_workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
        params![workspace_id, user_id],
    )
    .map_err(write_err)?;
    // A removal replicates as a tombstone; without it a stale grant still in
    // flight would put the member back on the other nodes.
    sync_capture::capture_member(&tx, workspace_id, user_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Platform administrators provision projects; other users need an explicit
/// organization-scoped grant because a workspace can execute code on a node.
pub fn may_create_workspace(db: &DbPool, org_id: &str, user_id: &str) -> Result<bool> {
    let conn = db.read().map_err(read_err)?;
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 WHERE EXISTS(SELECT 1 FROM user_accounts WHERE id=?2 AND is_active=1 AND (is_admin=1 OR role='admin')) OR EXISTS(SELECT 1 FROM code_workspace_creator_grants WHERE org_id=?1 AND user_id=?2)",
            params![org_id, user_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(read_err)?;
    Ok(found.is_some())
}

pub fn grant_creator(db: &DbPool, org_id: &str, user_id: &str, granted_by: &str) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "INSERT OR IGNORE INTO code_workspace_creator_grants (org_id, user_id, granted_by, created_at) \
         VALUES (?1, ?2, ?3, datetime('now'))",
        params![org_id, user_id, granted_by],
    )
    .map_err(write_err)?;
    // The grant is what lets a user create a workspace AT ALL, so it has to
    // reach the node they happen to be sitting at.
    sync_capture::capture_creator_grant(&tx, org_id, user_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

pub fn revoke_creator(db: &DbPool, org_id: &str, user_id: &str) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "DELETE FROM code_workspace_creator_grants WHERE org_id = ?1 AND user_id = ?2",
        params![org_id, user_id],
    )
    .map_err(write_err)?;
    sync_capture::capture_creator_grant(&tx, org_id, user_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

// =============================================================================
// Standing capability grants (§9.1)
// =============================================================================

/// Settings an administrator edits after the workspace exists (§25.4).
///
/// It lives here rather than in the handler because every registry write has to
/// capture for the sync ledger in its own transaction: a workspace whose
/// settings changed on one node and nowhere else is precisely the failure the
/// ledger exists to prevent.
#[allow(clippy::too_many_arguments)]
pub fn set_settings(
    db: &DbPool,
    workspace_id: &str,
    name: &str,
    autonomy_ceiling: &str,
    egress_policy: &str,
    target_branch: Option<&str>,
    index_enabled: bool,
    quota_disk_bytes: Option<i64>,
    quota_sessions: Option<i64>,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let changed = tx
        .execute(
            "UPDATE code_workspaces SET name = ?2, autonomy_ceiling = ?3, egress_policy = ?4, \
              target_branch = ?5, index_enabled = ?6, quota_disk_bytes = ?7, \
              quota_sessions = ?8, updated_at = datetime('now') WHERE id = ?1",
            params![
                workspace_id,
                name,
                autonomy_ceiling,
                egress_policy,
                target_branch,
                i64::from(index_enabled),
                quota_disk_bytes,
                quota_sessions,
            ],
        )
        .map_err(write_err)?;
    if changed == 0 {
        return Err(anyhow!("workspace not found"));
    }
    sync_capture::capture_workspace(&tx, workspace_id)?;
    tx.commit().map_err(write_err)?;

    // The registry column DECLARES the allowance; the node holding the bytes
    // enforces the RESERVATION, and the filesystem layer reads only the latter
    // (§13.5, `workspace_db::disk_quota`). Refreshing it at the next session
    // open would leave the old number enforced until then - a raised quota that
    // does not take effect and a lowered one that is not applied are both wrong
    // - so the declaration and the reservation move together.
    //
    // A node that does not host this workspace has no reservation to refresh:
    // `workspace_db::open` refuses a directory that was never provisioned, and
    // materialising one here would fake a runtime database for a workspace that
    // lives elsewhere.
    if paths::workspace_dir(workspace_id).is_ok_and(|dir| dir.is_dir()) {
        let pool = workspace_db::open(workspace_id)?;
        workspace_db::set_disk_quota(&pool, quota_disk_bytes)?;
    }
    Ok(())
}

/// Records which kind of credential the repository uses and the handle to it.
///
/// `secret_ref` replicates as a HANDLE and the material never does: the secret
/// is sealed with a per-node key and belongs on the node that runs git (§5.2).
pub fn set_repo_auth(
    db: &DbPool,
    workspace_id: &str,
    repo_auth_kind: &str,
    ssh_host_fingerprint: Option<&str>,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "UPDATE code_workspaces SET repo_auth_kind = ?2, ssh_host_fingerprint = ?3, \
         updated_at = datetime('now') WHERE id = ?1",
        params![workspace_id, repo_auth_kind, ssh_host_fingerprint],
    )
    .map_err(write_err)?;
    sync_capture::capture_workspace(&tx, workspace_id)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Adds a standing `always` grant. Identity is the (workspace, capability,
/// pattern) triple - the table's AUTOINCREMENT `id` is node-local and plays no
/// part in either the lookup or the replication.
pub fn add_allowlist_entry(
    db: &DbPool,
    workspace_id: &str,
    capability: &str,
    pattern: &str,
    created_by: &str,
) -> Result<()> {
    // The durable choke point for every standing grant, so the pattern rule is
    // enforced here and not only in the handlers that happen to call it.
    pep::validate_grant_pattern(pattern).map_err(|e| anyhow!("{e}"))?;
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "INSERT INTO code_workspace_allowlist \
           (workspace_id, capability, pattern, created_by, created_at) \
         VALUES (?1, ?2, ?3, ?4, datetime('now')) \
         ON CONFLICT(workspace_id, capability, pattern) DO NOTHING",
        params![workspace_id, capability, pattern, created_by],
    )
    .map_err(write_err)?;
    sync_capture::capture_allowlist_entry(&tx, workspace_id, capability, pattern)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Withdraws a standing grant. Returns true when a row was removed.
pub fn remove_allowlist_entry(
    db: &DbPool,
    workspace_id: &str,
    capability: &str,
    pattern: &str,
) -> Result<bool> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let removed = tx
        .execute(
            "DELETE FROM code_workspace_allowlist \
             WHERE workspace_id = ?1 AND capability = ?2 AND pattern = ?3",
            params![workspace_id, capability, pattern],
        )
        .map_err(write_err)?;
    // Withdrawing a standing permission must replicate as a tombstone, or a node
    // that still holds the older grant keeps executing on it.
    sync_capture::capture_allowlist_entry(&tx, workspace_id, capability, pattern)?;
    tx.commit().map_err(write_err)?;
    Ok(removed > 0)
}

// =============================================================================
// Provisioning saga
// =============================================================================
//
// Saga state is node-local run state (plan-01 §6): it lives in the instance
// content database (`code_studio::db`), not in the registry, so `local` here
// is that pool and never the main one. The durable outcome a remote UI needs
// travels on the workspace row (`status`, `status_detail`).

/// Records the outcome of one provisioning step. Idempotent per (workspace,
/// step) so a resumed saga overwrites its own history instead of appending a
/// second row nobody can order.
pub fn record_saga_step(
    local: &DbPool,
    workspace_id: &str,
    step: &str,
    status: SagaStepStatus,
    detail: Option<&str>,
) -> Result<()> {
    let conn = local.write().map_err(write_err)?;
    conn.execute(
        "INSERT INTO code_workspace_saga_steps (workspace_id, step, status, detail, updated_at) \
         VALUES (?1, ?2, ?3, ?4, datetime('now')) \
         ON CONFLICT(workspace_id, step) DO UPDATE SET \
            status = excluded.status, detail = excluded.detail, updated_at = excluded.updated_at",
        params![workspace_id, step, status.slug(), detail],
    )
    .map_err(write_err)?;
    Ok(())
}

pub fn list_saga_steps(local: &DbPool, workspace_id: &str) -> Result<Vec<SagaStepRecord>> {
    let conn = local.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT workspace_id, step, status, detail, updated_at \
             FROM code_workspace_saga_steps WHERE workspace_id = ?1 ORDER BY updated_at, step",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![workspace_id], |row| {
            Ok(SagaStepRecord {
                workspace_id: row.get(0)?,
                step: row.get(1)?,
                status: row.get(2)?,
                detail: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })
        .map_err(read_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(read_err)
}

/// True when the step already completed, so a resumed saga can skip it.
pub fn step_is_done(local: &DbPool, workspace_id: &str, step: &str) -> Result<bool> {
    let conn = local.read().map_err(read_err)?;
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM code_workspace_saga_steps WHERE workspace_id = ?1 AND step = ?2",
            params![workspace_id, step],
            |row| row.get(0),
        )
        .optional()
        .map_err(read_err)?;
    Ok(status.as_deref() == Some("done"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_studio::models::{AutonomyMode, EgressEnforcement, ExecMode};

    fn test_db() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = crate::db::init(&dir.path().join("tentaflow.db")).expect("init db");
        (dir, db)
    }

    fn sample(id: &str, owner: &str) -> NewWorkspace {
        NewWorkspace {
            id: id.to_string(),
            org_id: "org-1".into(),
            owner_user_id: owner.to_string(),
            name: "TentaFlow Core".into(),
            slug: "tentaflow-core".into(),
            node_id: "dev-ryzen".into(),
            exec_mode: ExecMode::TrustedNative,
            container_image: None,
            egress_enforcement: EgressEnforcement::Unrestricted,
            repo_kind: "git".into(),
            repo_url: Some("https://example.invalid/repo.git".into()),
            repo_auth_kind: Some("none".into()),
            secret_ref: None,
            ssh_host_fingerprint: None,
            default_branch: None,
            target_branch: None,
            autonomy_ceiling: AutonomyMode::Normal,
            egress_policy: "org_approved".into(),
            index_enabled: false,
            quota_disk_bytes: None,
            quota_sessions: None,
        }
    }

    #[test]
    fn a_non_member_cannot_tell_the_workspace_from_a_missing_one() {
        let (_dir, db) = test_db();
        create_workspace(&db, &sample("ws-1", "u-owner")).unwrap();
        assert!(get_workspace_for_member(&db, "ws-1", "u-stranger")
            .unwrap()
            .is_none());
        assert!(get_workspace_for_member(&db, "ws-missing", "u-stranger")
            .unwrap()
            .is_none());
        assert!(get_workspace_for_member(&db, "ws-1", "u-owner")
            .unwrap()
            .is_some());
    }

    #[test]
    fn the_vault_never_reaches_the_outbox() {
        let (_dir, db) = test_db();
        create_workspace(&db, &sample("ws-1", "u-owner")).unwrap();
        let conn = db.read().expect("db");
        let leaked: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM __tentaflow_core_sync_captures \
                 WHERE table_name IN ('code_workspace_secrets', \
                                      'session_assertion_jti', 'code_workspace_saga_steps')",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(leaked, 0);
        // The vault and the saga state are not merely unlisted for sync: they
        // are not in the main database at all (plan-01 §6), so nothing the
        // capture layer could ever be pointed at holds them.
        let present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN \
                 ('code_workspace_secrets', 'code_workspace_saga_steps')",
                [],
                |row| row.get(0),
            )
            .expect("schema query");
        assert_eq!(
            present, 0,
            "node-local content tables are back in the main database"
        );
    }
}
