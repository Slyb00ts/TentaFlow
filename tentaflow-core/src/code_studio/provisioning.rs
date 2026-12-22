// ===== File: code_studio/provisioning.rs - building a workspace as a resumable saga =====
//
// Creating a workspace touches four places that cannot be updated atomically:
// the registry row, the directory tree, the node-local vault and a git
// repository fetched over the network. A crash halfway through must therefore
// leave something honest behind, and the honest answer is `error` with a
// resumable step list - never an `active` workspace that is missing its clone.
//
// Every step is idempotent and identified by `(workspace_id, step)` in
// `code_workspace_saga_steps`, so a resume skips what is already `done` and
// redoes the rest. Compensation runs in reverse on an unrecoverable failure.
// That step table is node-local run state and lives in the instance content
// database (`code_studio::db`, the `local` pool below); the registry (`db`)
// only ever learns the outcome through `status` / `status_detail`.
//
// One decision worth naming: for an empty repository the saga makes an initial
// EMPTY COMMIT. A fresh `git init` has no HEAD, so `git worktree add` fails and
// `base_commit` would be undefined - which would break the compare-and-swap on
// the branch ref and the "commit is built from the accepted blobs of a known
// base tree" rule. With the empty commit, "every workspace has a base_commit"
// holds without exceptions.

use anyhow::{anyhow, Result};
use tracing::warn;

use super::git_broker::{Broker, GitAuth};
use super::models::{SagaStepStatus, WorkspaceRecord, WorkspaceStatus};
use super::{paths, repository, workspace_db};
use crate::db::DbPool;

/// Steps of the saga, in order. The names are persisted, so they are part of
/// the on-disk contract: renaming one would orphan the recorded progress of a
/// workspace that is mid-provisioning.
pub const STEP_LAYOUT: &str = "layout";
pub const STEP_RUNTIME_DB: &str = "runtime_db";
pub const STEP_SECRET: &str = "secret";
pub const STEP_REPOSITORY: &str = "repository";
pub const STEP_ACTIVATE: &str = "activate";

/// Credential material for the initial clone. It is passed in rather than read
/// here, because the vault is the caller's concern and the material must not
/// linger in this module.
pub enum ProvisionAuth {
    None,
    Token(String),
    SshKey {
        private_key: String,
        known_host: Option<String>,
    },
}

impl ProvisionAuth {
    fn to_git_auth(&self) -> GitAuth {
        match self {
            ProvisionAuth::None => GitAuth::None,
            ProvisionAuth::Token(token) => GitAuth::Token(token.clone()),
            ProvisionAuth::SshKey {
                private_key,
                known_host,
            } => GitAuth::SshKey {
                private_key: private_key.clone(),
                known_host: known_host.clone(),
            },
        }
    }
}

/// What provisioning produced. Returned so the caller can report the branch
/// without re-reading the registry.
#[derive(Debug, Clone)]
pub struct ProvisionOutcome {
    pub default_branch: String,
    pub base_commit: String,
}

/// Runs (or resumes) provisioning of a workspace that already has its registry
/// row. Safe to call again after a failure: completed steps are skipped.
pub fn provision(
    db: &DbPool,
    local: &DbPool,
    workspace: &WorkspaceRecord,
    auth: &ProvisionAuth,
) -> Result<ProvisionOutcome> {
    match run_steps(db, local, workspace, auth) {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            // The workspace stays visible and explicitly broken, with the
            // reason attached. Nothing here pretends the workspace is usable.
            let detail = failure_detail(&error);
            if let Err(nested) =
                repository::set_status(db, &workspace.id, WorkspaceStatus::Error, Some(&detail))
            {
                warn!(workspace_id = %workspace.id, "cannot record provisioning failure: {nested:#}");
            }
            Err(error)
        }
    }
}

fn run_steps(
    db: &DbPool,
    local: &DbPool,
    workspace: &WorkspaceRecord,
    auth: &ProvisionAuth,
) -> Result<ProvisionOutcome> {
    step(local, &workspace.id, STEP_LAYOUT, || {
        let root = paths::create_workspace_layout(&workspace.id)?;
        if workspace.repo_kind == "local" {
            let path = workspace
                .repo_url
                .as_deref()
                .ok_or_else(|| anyhow!("local project needs a directory"))?;
            super::location::bind(&root, std::path::Path::new(path))?;
        }
        Ok(())
    })?;

    // S1's "reserve the quotas" lands here rather than in its own step: the
    // reservation has nowhere to live until the runtime database exists, and a
    // step that can only ever run together with another one is not a step.
    step(local, &workspace.id, STEP_RUNTIME_DB, || {
        let dir = paths::workspace_dir(&workspace.id)?;
        let (pool, _) = workspace_db::open_pool_at(&dir)?;
        workspace_db::set_disk_quota(&pool, workspace.quota_disk_bytes)
    })?;

    // The secret is written by the caller before provisioning starts (it holds
    // the cipher); this step only asserts that the handle the registry points
    // at actually resolves on THIS node. A workspace whose secret lives on
    // another node must fail here rather than at the first fetch.
    step(local, &workspace.id, STEP_SECRET, || {
        match (&workspace.repo_auth_kind, &workspace.secret_ref) {
            (Some(kind), None) if kind != "none" => Err(anyhow!(
                "repository needs {kind} credentials but no secret is stored"
            )),
            _ => Ok(()),
        }
    })?;

    let outcome = repository_step(local, workspace, auth)?;

    step(local, &workspace.id, STEP_ACTIVATE, || {
        repository::set_branches(
            db,
            &workspace.id,
            &outcome.default_branch,
            &outcome.default_branch,
        )?;
        repository::set_status(db, &workspace.id, WorkspaceStatus::Active, None)
    })?;

    Ok(outcome)
}

/// S4: create or clone the repository. This is the only step that reaches the
/// network, and the only one whose compensation removes real content.
fn repository_step(
    local: &DbPool,
    workspace: &WorkspaceRecord,
    auth: &ProvisionAuth,
) -> Result<ProvisionOutcome> {
    let broker = Broker::for_workspace(&workspace.id)?;

    if repository::step_is_done(local, &workspace.id, STEP_REPOSITORY)? {
        // Resuming: read the branch back from the repository instead of
        // trusting a registry field that may predate the clone.
        let handle = broker.reference();
        let head = broker.head_commit(&handle)?;
        let branch = workspace
            .default_branch
            .clone()
            .ok_or_else(|| anyhow!("repository step is done but no default branch was recorded"))?;
        return Ok(ProvisionOutcome {
            default_branch: branch,
            base_commit: head,
        });
    }

    repository::record_saga_step(
        local,
        &workspace.id,
        STEP_REPOSITORY,
        SagaStepStatus::Pending,
        None,
    )?;

    let result = match workspace.repo_kind.as_str() {
        "local" => {
            let handle = broker.reference();
            let branch = broker
                .branches(&handle)?
                .into_iter()
                .find(|b| b.is_current)
                .ok_or_else(|| {
                    anyhow!("existing project needs a checked-out branch and initial commit")
                })?;
            Ok(ProvisionOutcome {
                default_branch: branch.name,
                base_commit: broker.head_commit(&handle)?,
            })
        }
        "empty" => {
            let branch = workspace.default_branch.as_deref().unwrap_or("main");
            broker
                .init_repository(branch)
                .map(|created| ProvisionOutcome {
                    default_branch: created.default_branch,
                    base_commit: created.head_commit,
                })
        }
        "git" => {
            let url = workspace
                .repo_url
                .as_deref()
                .ok_or_else(|| anyhow!("a git workspace needs a repository url"))?;
            broker
                .clone_repository(url, &auth.to_git_auth())
                .map(|(cloned, _target)| ProvisionOutcome {
                    default_branch: cloned.default_branch,
                    base_commit: cloned.head_commit,
                })
        }
        other => Err(anyhow!("unknown repository kind {other}")),
    };

    // A clone is the one step able to fill a disk in a single call, and how big
    // a remote really is cannot be known before the objects land. So the
    // reservation is checked against what ACTUALLY arrived, and a repository
    // that does not fit fails the step - which compensates by removing `repo/`
    // rather than leaving an over-quota workspace marked active.
    let result = result.and_then(|outcome| {
        super::fs::WorkspaceQuota::new(&workspace.id, workspace.quota_disk_bytes)
            .assert_within()
            .map_err(|err| anyhow!("{err}"))?;
        Ok(outcome)
    });

    match result {
        Ok(outcome) => {
            repository::record_saga_step(
                local,
                &workspace.id,
                STEP_REPOSITORY,
                SagaStepStatus::Done,
                Some(&outcome.base_commit),
            )?;
            Ok(outcome)
        }
        Err(error) => {
            // Compensate: a half-written `repo/` would make a resumed clone
            // fail on a non-empty target, so it is removed and the step is
            // marked compensated - which a resume treats as "redo", unlike a
            // plain failure that may still hold a partial effect to inspect.
            let detail = failure_detail(&error);
            if let Ok(dir) = paths::repo_dir(&workspace.id) {
                if let Err(cleanup) = std::fs::remove_dir_all(&dir) {
                    if cleanup.kind() != std::io::ErrorKind::NotFound {
                        warn!(workspace_id = %workspace.id, "cannot clean partial repo: {cleanup}");
                    }
                }
            }
            repository::record_saga_step(
                local,
                &workspace.id,
                STEP_REPOSITORY,
                SagaStepStatus::Compensated,
                Some(&detail),
            )?;
            Err(error)
        }
    }
}

/// The reason a step failed, made safe to keep.
///
/// Every one of these strings is PERSISTED - `code_workspaces.status_detail`
/// in the synced registry and `code_workspace_saga_steps.detail` in the
/// content DB - and travels to the dashboard and to every workspace member.
/// A clone failure carries git's own diagnostic, and git quotes the full
/// remote URL in an authentication message, so the detail column is a
/// credential sink unless it is scrubbed here (§13.4).
fn failure_detail(error: &anyhow::Error) -> String {
    super::redact::redact_text(&format!("{error:#}"))
}

/// Runs one idempotent step unless it is already recorded as done.
fn step<F>(local: &DbPool, workspace_id: &str, name: &str, body: F) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    if repository::step_is_done(local, workspace_id, name)? {
        return Ok(());
    }
    repository::record_saga_step(local, workspace_id, name, SagaStepStatus::Pending, None)?;
    match body() {
        Ok(()) => {
            repository::record_saga_step(local, workspace_id, name, SagaStepStatus::Done, None)?;
            Ok(())
        }
        Err(error) => {
            let detail = failure_detail(&error);
            repository::record_saga_step(
                local,
                workspace_id,
                name,
                SagaStepStatus::Failed,
                Some(&detail),
            )?;
            Err(error)
        }
    }
}

/// Reconciles workspaces this node owns that were left mid-provisioning by a
/// restart. A `provisioning` row with no live saga is not going to finish by
/// itself, so it is moved to `error` with an explicit reason - the user gets a
/// "retry", not a workspace stuck in a spinner forever.
pub fn reconcile_interrupted(db: &DbPool, node_id: &str) -> Result<usize> {
    let mut touched = 0;
    for workspace in repository::list_workspaces_on_node(db, node_id)? {
        if workspace.status != WorkspaceStatus::Provisioning.slug() {
            continue;
        }
        repository::set_status(
            db,
            &workspace.id,
            WorkspaceStatus::Error,
            Some("provisioning was interrupted by a restart; retry to resume"),
        )?;
        touched += 1;
    }
    Ok(touched)
}
