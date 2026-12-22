// ===== File: code_studio/session.rs - opening, listing and closing a work session =====
//
// A session is one person working on one branch of one workspace. Opening it
// creates a git worktree and the runtime rows that describe it; closing it
// removes the worktree but NEVER the branch - the branch carries the work and
// is subject to retention, not to a window being closed.
//
// The same "resumable saga" shape as provisioning applies, for the same reason:
// a worktree on disk and a row in `workspace.db` cannot be created atomically.
// Here it is small enough to handle inline, but the ordering is deliberate -
// the row is written LAST, so a crash leaves an orphan directory (harmless,
// detected and cleaned by `reconcile_orphans`) rather than a session row
// pointing at a worktree that does not exist (which every later call would trip
// over).

use anyhow::{anyhow, Result};
use rusqlite::OptionalExtension;
use tracing::warn;

use super::git_broker::Broker;
use super::models::{AutonomyMode, WorkspaceRecord, WorkspaceRole};
use super::sandbox;
use super::workspace_db;
use crate::db::DbPool;

/// Parallel sessions one person may hold open in one workspace when the
/// workspace names no quota of its own (§25.3).
pub const DEFAULT_SESSION_QUOTA: i64 = 3;

fn activity_lock(workspace_id: &str, session_id: &str) -> Result<std::sync::Arc<tokio::sync::RwLock<()>>> {
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    type Locks = std::collections::HashMap<(String, String), Weak<tokio::sync::RwLock<()>>>;
    static LOCKS: OnceLock<Mutex<Locks>> = OnceLock::new();
    let mut locks = LOCKS.get_or_init(|| Mutex::new(Locks::new())).lock()
        .map_err(|_| anyhow!("session activity registry is unavailable"))?;
    locks.retain(|_, value| value.strong_count() > 0);
    let key = (workspace_id.to_string(), session_id.to_string());
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) { return Ok(lock); }
    let lock = Arc::new(tokio::sync::RwLock::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

pub fn acquire_activity(workspace_id: &str, session_id: &str) -> Result<tokio::sync::OwnedRwLockReadGuard<()>> {
    activity_lock(workspace_id, session_id)?.try_read_owned().map_err(|_| anyhow!("session is closing"))
}

pub fn acquire_lifecycle(workspace_id: &str) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>> {
    activity_lock(workspace_id, "")?.try_write_owned().map_err(|_| anyhow!("project has an operation in progress"))
}

/// A session as the UI and the coordinator see it.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: String,
    pub workspace_id: String,
    pub user_id: String,
    pub title: String,
    pub branch: String,
    pub autonomy_mode: String,
    pub flow_id: String,
    pub flow_version_id: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
}

/// What the caller decides when opening a session. The branch is NOT among
/// them: it is derived, so two sessions of the same user cannot collide and a
/// request cannot aim a session at an arbitrary branch.
#[derive(Debug, Clone)]
pub struct NewSession {
    pub id: String,
    pub user_id: String,
    /// Short human-readable slug of the user, used in the branch name.
    pub user_slug: String,
    pub title: String,
    pub autonomy_mode: AutonomyMode,
    pub flow_id: String,
    /// Version of the harness flow this session is pinned to. A session must
    /// not change shape mid-flight because someone edited the flow.
    pub flow_version_id: String,
}

/// Branch of a session: `cs/<user>/<session prefix>`. Derived rather than
/// chosen, and short enough to read in a git log.
pub fn session_branch(user_slug: &str, session_id: &str) -> String {
    let slug = sanitize_slug(user_slug);
    let short: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    format!("cs/{slug}/{short}")
}

/// First unused branch of the `cs/<user>/<short>` family (§25.2).
///
/// The short id is eight characters of a UUID, so two sessions of the same user
/// CAN derive the same name - and `git worktree add -b` would then fail with a
/// message about an existing branch, which tells the user nothing about what to
/// do. The suffix is `-2`, `-3`, … so the relationship between the two sessions
/// stays readable in a git log.
fn free_branch_name(broker: &Broker, base: &str) -> Result<String> {
    let taken: std::collections::HashSet<String> = broker
        .branches(&broker.reference())?
        .into_iter()
        .map(|line| line.name)
        .collect();
    if !taken.contains(base) {
        return Ok(base.to_string());
    }
    // Bounded rather than unbounded: a user with 64 colliding sessions has a
    // problem no naming scheme fixes, and an endless loop would hide it.
    for suffix in 2..=64u32 {
        let candidate = format!("{base}-{suffix}");
        if !taken.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err(anyhow!(
        "cannot derive a free branch name from '{base}'; too many sessions share it"
    ))
}

fn sanitize_slug(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "user".to_string()
    } else {
        trimmed.chars().take(24).collect()
    }
}

/// Opens a session: worktree first, runtime rows second.
///
/// The autonomy mode is clamped to the workspace ceiling here rather than
/// trusted from the request - the ceiling is the whole point of the setting,
/// and a wire value that exceeds it is a request to be corrected, not obeyed.
pub fn open_session(
    workspace: &WorkspaceRecord,
    role: WorkspaceRole,
    new: &NewSession,
) -> Result<SessionRecord> {
    if role < WorkspaceRole::Editor {
        return Err(anyhow!("opening a session requires the editor role"));
    }
    if workspace.status != "active" {
        return Err(anyhow!(
            "workspace is {}, not active; sessions cannot be opened",
            workspace.status
        ));
    }
    let ceiling = AutonomyMode::from_slug(&workspace.autonomy_ceiling)
        .ok_or_else(|| anyhow!("workspace has an unknown autonomy ceiling"))?;
    let autonomy = new.autonomy_mode.min(ceiling);

    let start_point = workspace
        .default_branch
        .as_deref()
        .ok_or_else(|| anyhow!("workspace has no default branch; provisioning did not finish"))?;
    let branch = session_branch(&new.user_slug, &new.id);

    // A worktree is a full checkout, so a workspace already over its allowance
    // must not be given another one. This is also where the node's reservation
    // catches up with the registry: the record in hand is the current
    // declaration, and the filesystem layer reads the reservation rather than
    // the registry (it is reached with two ids and nothing else).
    let pool = workspace_db::open(&workspace.id)?;
    workspace_db::set_disk_quota(&pool, workspace.quota_disk_bytes)?;
    super::fs::WorkspaceQuota::new(&workspace.id, workspace.quota_disk_bytes)
        .assert_within()
        .map_err(|err| anyhow!("{err}"))?;

    let broker = Broker::for_workspace(&workspace.id)?;
    if workspace.repo_kind == "local" {
        let worktree = super::location::resolve(&super::paths::workspace_dir(&workspace.id)?)?
            .ok_or_else(|| anyhow!("local project binding is missing"))?;
        super::process_sandbox::validate_workspace_tree(&worktree)?;
        let branch = broker
            .branches(&broker.reference())?
            .into_iter()
            .find(|b| b.is_current)
            .ok_or_else(|| anyhow!("local project has no checked-out branch"))?;
        let head = broker.head_commit(&broker.reference())?;
        return insert_session_rows(
            &pool,
            workspace,
            new,
            &branch.name,
            autonomy,
            &worktree.display().to_string(),
            &head,
        );
    }
    let branch = free_branch_name(&broker, &branch)?;
    let worktree = broker.add_session_worktree(&new.id, &branch, start_point)?;
    let head = broker.head_commit(&broker.session(&new.id)?)?;

    let written = insert_session_rows(
        &pool,
        workspace,
        new,
        &branch,
        autonomy,
        &worktree.display().to_string(),
        &head,
    );
    if written.is_err() {
        // The row is what makes a session real; without it the worktree is
        // garbage that would confuse the next reconcile. Remove it now rather
        // than leaving cleanup to a sweeper.
        if let Err(cleanup) = broker.remove_session_worktree(&new.id) {
            warn!(session_id = %new.id, "cannot remove worktree of a failed session: {cleanup:#}");
        }
    }
    written
}

#[allow(clippy::too_many_arguments)]
fn insert_session_rows(
    pool: &DbPool,
    workspace: &WorkspaceRecord,
    new: &NewSession,
    branch: &str,
    autonomy: AutonomyMode,
    worktree_path: &str,
    head_commit: &str,
) -> Result<SessionRecord> {
    let quota = workspace.quota_sessions.unwrap_or(DEFAULT_SESSION_QUOTA);
    let mut conn = pool
        .write()
        .map_err(|e| anyhow!("workspace db write: {e}"))?;
    let tx = conn.transaction()?;
    // The slot is CLAIMED, not checked and then taken: counting first and
    // inserting afterwards lets two simultaneous opens both read `quota - 1`
    // and both write, which is how a quota of three becomes four open sessions.
    // One conditional INSERT decides it, the way Project Studio claims a pool
    // item with a single `UPDATE … WHERE`. `waiting_user` still holds a slot -
    // only a closed or failed session gives one back.
    let claimed = tx.execute(
        "INSERT INTO sessions (id, workspace_id, user_id, title, branch, autonomy_mode, \
          flow_id, flow_version_id, status, created_at, updated_at) \
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'idle', datetime('now'), datetime('now') \
         WHERE (SELECT COUNT(*) FROM sessions WHERE user_id = ?3 \
                 AND status NOT IN ('closed','failed','cancelled')) < ?9 \
           AND (?10 = 0 OR NOT EXISTS (SELECT 1 FROM sessions WHERE status != 'closed'))",
        rusqlite::params![
            new.id,
            workspace.id,
            new.user_id,
            new.title,
            branch,
            autonomy.slug(),
            new.flow_id,
            new.flow_version_id,
            quota,
            i64::from(workspace.repo_kind == "local"),
        ],
    )?;
    if claimed == 0 {
        if workspace.repo_kind == "local" {
            return Err(anyhow!(
                "this directory already has an open session; close it before starting another"
            ));
        }
        return Err(anyhow!(
            "you already have {quota} open session(s) in this workspace"
        ));
    }
    tx.execute(
        "INSERT INTO worktrees (id, session_id, purpose, op_id, path, branch, head_commit, \
          base_commit, state, created_at) \
         VALUES (?1, ?1, 'work', NULL, ?2, ?3, ?4, ?4, 'ready', datetime('now'))",
        rusqlite::params![new.id, worktree_path, branch, head_commit],
    )?;
    tx.commit()?;
    drop(conn);

    get_session(pool, &new.id)?.ok_or_else(|| anyhow!("session vanished right after insert"))
}

pub fn get_session(pool: &DbPool, session_id: &str) -> Result<Option<SessionRecord>> {
    let conn = pool.read().map_err(|e| anyhow!("workspace db read: {e}"))?;
    let row = conn
        .query_row(
            "SELECT id, workspace_id, user_id, title, branch, autonomy_mode, flow_id, \
              flow_version_id, status, created_at, updated_at, closed_at \
             FROM sessions WHERE id = ?1",
            rusqlite::params![session_id],
            read_session,
        )
        .optional()?;
    Ok(row)
}

/// Sessions of one user, newest first. Sessions are private: the server filters
/// by user id here, and there is no administrator bypass - a session holds the
/// person's unfinished work and their conversation with the agent.
pub fn list_sessions_for_user(pool: &DbPool, user_id: &str) -> Result<Vec<SessionRecord>> {
    let conn = pool.read().map_err(|e| anyhow!("workspace db read: {e}"))?;
    let mut stmt = conn.prepare(
        "SELECT id, workspace_id, user_id, title, branch, autonomy_mode, flow_id, \
          flow_version_id, status, created_at, updated_at, closed_at \
         FROM sessions WHERE user_id = ?1 ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map(rusqlite::params![user_id], read_session)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn read_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        user_id: row.get(2)?,
        title: row.get(3)?,
        branch: row.get(4)?,
        autonomy_mode: row.get(5)?,
        flow_id: row.get(6)?,
        flow_version_id: row.get(7)?,
        status: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
        closed_at: row.get(11)?,
    })
}

/// Closes a session and removes its working worktree. The BRANCH survives: it
/// holds the work, and deleting it here would destroy unmerged commits because
/// someone closed a tab.
///
/// An integration worktree in state `held` is also kept - a merge waiting for a
/// conflict resolution is exactly what a later revision run needs.
pub fn close_session(workspace_id: &str, pool: &DbPool, session_id: &str) -> Result<()> {
    let _activity = activity_lock(workspace_id, session_id)?.try_write_owned()
        .map_err(|_| anyhow!("session has an operation in progress; stop it before closing"))?;
    let broker = Broker::for_workspace(workspace_id)?;
    if super::location::resolve(&super::paths::workspace_dir(workspace_id)?)?.is_none()
        && broker.session_worktree(session_id)?.exists()
        && !broker.status(session_id)?.is_empty()
    {
        return Err(anyhow!(
            "session has uncommitted files; commit or explicitly discard them before closing"
        ));
    }
    let held = held_integration_worktrees(pool, session_id)?;
    if !held.is_empty() {
        return Err(anyhow!(
            "session has {} unresolved merge worktree(s); resolve or abandon the merge first",
            held.len()
        ));
    }

    // The writer slot stays claimed until sandbox teardown succeeds, so a
    // surviving process cannot overlap the next user's direct session.
    match sandbox::release_session_sandboxes(
        &super::paths::workspace_dir(workspace_id)?,
        pool,
        session_id,
    ) {
        Ok(0) => {}
        Ok(count) => tracing::debug!(session_id, count, "shared sandboxes destroyed with session"),
        Err(error) => {
            return Err(anyhow!(
                "cannot close session while its sandbox is still active: {error:#}"
            ))
        }
    }

    match broker.remove_session_worktree(session_id) {
        Ok(()) => {}
        Err(error) => {
            // A worktree that is already gone must not block closing; anything
            // else is reported, because silently marking a session closed while
            // its directory lives on is how disk quota disappears.
            let path = broker.session_worktree(session_id)?;
            if path.exists() {
                return Err(error);
            }
        }
    }

    let conn = pool
        .write()
        .map_err(|e| anyhow!("workspace db write: {e}"))?;
    conn.execute(
        "UPDATE worktrees SET state='removed', removed_at=datetime('now') \
         WHERE session_id = ?1 AND purpose='work'",
        rusqlite::params![session_id],
    )?;
    let changed = conn.execute(
        "UPDATE sessions SET status='closed', closed_at=datetime('now'), \
         updated_at=datetime('now') WHERE id = ?1",
        rusqlite::params![session_id],
    )?;
    if changed == 0 {
        return Err(anyhow!("session not found"));
    }
    Ok(())
}

fn held_integration_worktrees(pool: &DbPool, session_id: &str) -> Result<Vec<String>> {
    let conn = pool.read().map_err(|e| anyhow!("workspace db read: {e}"))?;
    let mut stmt = conn.prepare(
        "SELECT id FROM worktrees \
         WHERE session_id = ?1 AND purpose='integration' AND state='held'",
    )?;
    let rows = stmt.query_map(rusqlite::params![session_id], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The conversation a session keeps in the main history store. Its runs are
/// sessions of their own, so each of them is told to continue this one.
pub(crate) fn conversation_key(session_id: &str) -> String {
    format!("code-session:{session_id}")
}

/// Every session of one workspace with the person it belongs to.
pub(crate) fn session_owners(pool: &DbPool) -> Result<Vec<(String, String)>> {
    let conn = pool.read().map_err(|e| anyhow!("workspace db read: {e}"))?;
    let mut stmt = conn.prepare("SELECT id, user_id FROM sessions WHERE user_id <> ''")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Ids of every session of one workspace, oldest first. The startup
/// reconciliation needs them ALL - including closed ones - because §13.3
/// arbitrates the cached status column against the event tail, and a column
/// that drifted is exactly the case where the status cannot be trusted to
/// pre-filter the query.
pub fn list_session_ids(pool: &DbPool) -> Result<Vec<String>> {
    let conn = pool.read().map_err(|e| anyhow!("workspace db read: {e}"))?;
    let mut stmt = conn.prepare("SELECT id FROM sessions ORDER BY created_at")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Marks sessions left `running` or `waiting_user` by a restart as
/// `interrupted`. A process that was executing their runs no longer exists, so
/// leaving them "running" would show a spinner nobody is turning.
pub fn reconcile_interrupted(pool: &DbPool) -> Result<usize> {
    let conn = pool
        .write()
        .map_err(|e| anyhow!("workspace db write: {e}"))?;
    let changed = conn.execute(
        "UPDATE sessions SET status='interrupted', updated_at=datetime('now') \
         WHERE status IN ('creating','running','waiting_user','closing')",
        [],
    )?;
    Ok(changed)
}

// =============================================================================
// Sub-agent runs of a session
// =============================================================================

/// One sub-agent run a delegation registers on a session.
#[derive(Debug, Clone, Copy)]
pub struct SubagentRun<'a> {
    /// Id the run will be created under, minted before the run starts so its
    /// row and timeline entry exist by the time it can report anything.
    pub run_id: &'a str,
    pub parent_run_id: &'a str,
    pub agent_id: &'a str,
}

/// Registers every sub-agent of one delegation on the session: its row in
/// `session_runs` and its `run_started` timeline entry, in one transaction, so
/// the dock and the timeline never show a run the other does not know about.
///
/// There is no ceiling on how many runs a session may start. A session is where
/// a person works on a project for as long as the project takes; a fixed count
/// ended long-lived sessions mid-turn and left them unusable.
pub fn register_subagent_runs(
    pool: &DbPool,
    session_id: &str,
    runs: &[SubagentRun<'_>],
) -> Result<()> {
    if runs.is_empty() {
        return Ok(());
    }
    let mut conn = pool
        .write()
        .map_err(|e| anyhow!("workspace db write: {e}"))?;
    let tx = conn.transaction()?;
    for run in runs {
        // MAX(ordinal) is taken INSIDE the insert, so two delegations landing
        // at once cannot hand out the same ordinal.
        tx.execute(
            "INSERT INTO session_runs \
               (run_id, session_id, ordinal, kind, trigger, parent_run_id, agent_id, \
                status, started_at) \
             SELECT ?1, ?2, COALESCE(MAX(ordinal), 0) + 1, 'subagent', 'agent_spawn', \
                    ?3, ?4, 'running', datetime('now') \
             FROM session_runs WHERE session_id = ?2",
            rusqlite::params![run.run_id, session_id, run.parent_run_id, run.agent_id],
        )?;
        super::events::append_in_tx(
            &tx,
            session_id,
            super::events::SessionEvent::new(
                format!("run:{}:started", run.run_id),
                super::events::EventPayload::RunStarted {
                    run_id: run.run_id.to_string(),
                    kind: "subagent".to_string(),
                    trigger: "agent_spawn".to_string(),
                },
            )
            .with_run(run.run_id)
            .with_agent(run.agent_id),
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// How a sub-agent run ended, as the run manager settled it.
#[derive(Debug, Clone, Copy, Default)]
pub struct SubagentRunEnd<'a> {
    pub status: &'a str,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub model: Option<&'a str>,
    pub error: Option<&'a str>,
}

/// Closes the session row of a settled sub-agent run and journals the end.
///
/// Deliberately scoped to `kind='subagent'`: the root turn's row belongs to the
/// session coordinator's watcher, which also carries the turn's accounting, and
/// two writers closing one row would make the first one win and the second one
/// lose its data. A row somebody already closed is left alone.
///
/// A claimed slot is never given back - not even for a run that failed to
/// launch, which is closed through here too. The budget counts what a session
/// STARTED, so returning a slot would let a failing spawn be retried without
/// end.
pub fn close_subagent_run(
    pool: &DbPool,
    session_id: &str,
    run_id: &str,
    end: SubagentRunEnd<'_>,
) -> Result<()> {
    {
        let conn = pool
            .write()
            .map_err(|e| anyhow!("workspace db write: {e}"))?;
        let closed = conn.execute(
            "UPDATE session_runs SET status = ?2, finished_at = datetime('now'), \
               prompt_tokens = ?3, completion_tokens = ?4, model = ?5 \
             WHERE run_id = ?1 AND kind = 'subagent' \
               AND status NOT IN ('completed','failed','cancelled','cancelling')",
            rusqlite::params![
                run_id,
                end.status,
                end.prompt_tokens,
                end.completion_tokens,
                end.model
            ],
        )?;
        if closed == 0 {
            return Ok(());
        }
    }
    super::events::append(
        pool,
        session_id,
        super::events::SessionEvent::new(
            format!("run:{run_id}:finished"),
            super::events::EventPayload::RunFinished {
                run_id: run_id.to_string(),
                status: end.status.to_string(),
                error: end.error.map(str::to_string),
            },
        )
        .with_run(run_id),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_studio::models::{EgressEnforcement, ExecMode, NewWorkspace, WorkspaceStatus};
    use crate::code_studio::{provisioning, repository};

    struct Fixture {
        _data: tempfile::TempDir,
        _registry: tempfile::TempDir,
        db: DbPool,
        workspace: WorkspaceRecord,
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn fixture(workspace_id: &str) -> Fixture {
        fixture_with_quota(workspace_id, None)
    }

    fn fixture_with_quota(workspace_id: &str, quota_sessions: Option<i64>) -> Fixture {
        let data = tempfile::tempdir().expect("data dir");
        crate::paths::set_category_override(
            crate::paths::StorageCategory::Data,
            Some(data.path().to_string_lossy().to_string()),
        );
        let registry = tempfile::tempdir().expect("registry dir");
        let db = crate::db::init(&registry.path().join("tentaflow.db")).expect("init db");
        let workspace = repository::create_workspace(
            &db,
            &NewWorkspace {
                id: workspace_id.to_string(),
                org_id: "org-1".into(),
                owner_user_id: "u-1".into(),
                name: "Workspace".into(),
                slug: workspace_id.to_string(),
                node_id: "node-1".into(),
                exec_mode: ExecMode::TrustedNative,
                container_image: None,
                egress_enforcement: EgressEnforcement::Unrestricted,
                repo_kind: "empty".into(),
                repo_url: None,
                repo_auth_kind: Some("none".into()),
                secret_ref: None,
                ssh_host_fingerprint: None,
                default_branch: Some("main".into()),
                target_branch: None,
                autonomy_ceiling: AutonomyMode::AutoEdit,
                egress_policy: "org_approved".into(),
                index_enabled: false,
                quota_disk_bytes: None,
                quota_sessions,
            },
        )
        .expect("create workspace");
        provisioning::provision(
            &db,
            &crate::code_studio::db::test_pool(),
            &workspace,
            &provisioning::ProvisionAuth::None,
        )
        .expect("provision");
        let workspace = repository::get_workspace(&db, workspace_id)
            .unwrap()
            .unwrap();
        Fixture {
            _data: data,
            _registry: registry,
            db,
            workspace,
        }
    }

    fn release() {
        crate::paths::set_category_override(crate::paths::StorageCategory::Data, None);
    }

    fn new_session(id: &str) -> NewSession {
        NewSession {
            id: id.to_string(),
            user_id: "u-1".into(),
            user_slug: "Piotr".into(),
            title: "Add the embeddings endpoint".into(),
            autonomy_mode: AutonomyMode::Normal,
            flow_id: "cs-harness-critic".into(),
            flow_version_id: "v1".into(),
        }
    }

    #[test]
    fn a_viewer_cannot_open_a_session_and_neither_can_anyone_on_a_broken_workspace() {
        let _guard = crate::code_studio::paths::test_data_dir_guard();
        if !git_available() {
            eprintln!("skipping: git is not installed");
            return;
        }
        let fx = fixture("ws-role");
        assert!(open_session(&fx.workspace, WorkspaceRole::Viewer, &new_session("s-1")).is_err());

        repository::set_status(&fx.db, "ws-role", WorkspaceStatus::Error, Some("broken")).unwrap();
        let broken = repository::get_workspace(&fx.db, "ws-role")
            .unwrap()
            .unwrap();
        assert!(open_session(&broken, WorkspaceRole::Owner, &new_session("s-2")).is_err());
        release();
    }
}
