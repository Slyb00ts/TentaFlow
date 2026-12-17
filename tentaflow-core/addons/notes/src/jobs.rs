// =============================================================================
// File: addons/notes/src/jobs.rs
// Purpose: background jobs of the Notes workspace - work too long for a UI
//          action's 2 s: emptying the trash, deleting a folder with its
//          subtree and notes, renaming / merging / deleting a tag. A panel
//          action starts one with `start`; Core runs `job.<name>` as the user
//          whose action started it, and the job reports progress to that tab
//          at `PROGRESS_PATH`.
// Example: jobs::start(&jobs::Job::EmptyTrash, Some("job_done"))?;
// =============================================================================

use crate::errors::NotesError;
use serde_json::{json, Value as JsonValue};
use tentaflow_addon_sdk::ui_v1::{state_path, PatchOp, PatchOpKind, Value as CborValue};
use tentaflow_addon_sdk::{job_start, job_state, AbiError, JobState};

use crate::db::{resolve_user_ctx, UserCtx};

pub const JOB_EMPTY_TRASH: &str = "notes.empty_trash";
pub const JOB_DELETE_FOLDER: &str = "notes.delete_folder";
pub const JOB_RENAME_TAG: &str = "notes.rename_tag";
pub const JOB_DELETE_TAG: &str = "notes.delete_tag";
/// Job param carrying the starting tab's panel epoch.
pub const JOB_EPOCH_PARAM: &str = "panel_epoch";
/// Panel state path of the running job's progress: `{job, done, total}`.
pub const PROGRESS_PATH: &str = "jobs.progress";

/// One job of the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    EmptyTrash,
    DeleteFolder { folder_id: String },
    RenameTag { from: String, to: String },
    DeleteTag { tag: String },
}

impl Job {
    pub fn name(&self) -> &'static str {
        match self {
            Job::EmptyTrash => JOB_EMPTY_TRASH,
            Job::DeleteFolder { .. } => JOB_DELETE_FOLDER,
            Job::RenameTag { .. } => JOB_RENAME_TAG,
            Job::DeleteTag { .. } => JOB_DELETE_TAG,
        }
    }

    /// Job params, the starting tab's epoch included. Pure - unit-tested.
    pub fn params(&self, epoch: u64) -> JsonValue {
        let mut p = match self {
            Job::EmptyTrash => json!({}),
            Job::DeleteFolder { folder_id } => json!({"folder_id": folder_id}),
            Job::RenameTag { from, to } => json!({"from": from, "to": to}),
            Job::DeleteTag { tag } => json!({"tag": tag}),
        };
        p[JOB_EPOCH_PARAM] = json!(epoch);
        p
    }

    /// The job named `name` with its params. Pure - unit-tested.
    pub fn parse(name: &str, params: &JsonValue) -> Option<Job> {
        let s = |k: &str| params.get(k).and_then(|v| v.as_str()).map(str::to_string);
        match name {
            JOB_EMPTY_TRASH => Some(Job::EmptyTrash),
            JOB_DELETE_FOLDER => Some(Job::DeleteFolder {
                folder_id: s("folder_id")?,
            }),
            JOB_RENAME_TAG => Some(Job::RenameTag {
                from: s("from")?,
                to: s("to")?,
            }),
            JOB_DELETE_TAG => Some(Job::DeleteTag { tag: s("tag")? }),
            _ => None,
        }
    }
}

/// Starts `job` from a UI action of the current tab; `on_complete` is the
/// host-only action Core runs on that tab when the job ends. Returns the job
/// id.
pub fn start(job: &Job, on_complete: Option<&str>) -> Result<String, NotesError> {
    job_start(
        job.name(),
        &job.params(crate::ui::panel_epoch()),
        on_complete,
    )
    .map(|id| id.as_str().to_string())
    .map_err(|e| match e {
        AbiError::QuotaExceeded => NotesError::JobQuota,
        other => NotesError::internal("job start", format!("{other:?}")),
    })
}

/// Whether the running job was cancelled or ran out of time. Outside a job
/// (the same body called directly) never.
pub fn stopped() -> bool {
    matches!(
        job_state(),
        Ok(JobState::Cancelled) | Ok(JobState::TimedOut)
    )
}

fn progress_op(job: &str, done: usize, total: usize) -> PatchOp {
    let text = |s: &str| CborValue::Text(s.into());
    PatchOp {
        path: state_path(PROGRESS_PATH),
        op: PatchOpKind::Set {
            value: CborValue::Map(vec![
                (text("job"), text(job)),
                (text("done"), CborValue::U64(done as u64)),
                (text("total"), CborValue::U64(total as u64)),
            ]),
        },
    }
}

/// Runs job `job.<name>` for `user_id`. The epoch is already adopted.
pub fn handle(name: &str, params: &JsonValue, user_id: &str) -> JsonValue {
    let Some(job) = Job::parse(name, params) else {
        return json!({"ok": false, "error": format!("unknown job: {name}")});
    };
    let ctx: UserCtx = match resolve_user_ctx(user_id) {
        Ok(c) => c,
        Err(e) => return job_failure(None, &e),
    };
    let job_name = job.name();
    // The tab may be gone; progress is a courtesy, not part of the work.
    let mut progress = |done: usize, total: usize| {
        crate::ui::send_state_patch(vec![progress_op(job_name, done, total)]);
    };
    let result = match &job {
        Job::EmptyTrash => {
            crate::trash::empty_trash(&ctx, &mut progress).map(|n| json!({"purged": n}))
        }
        Job::DeleteFolder { folder_id } => {
            crate::folders::delete_tree(&ctx, folder_id, &mut progress)
                .map(|s| json!({"folders": s.folders, "notes": s.notes}))
        }
        Job::RenameTag { from, to } => {
            crate::tags::rename(&ctx, from, to, &mut progress).map(|n| json!({"notes": n}))
        }
        Job::DeleteTag { tag } => {
            crate::tags::delete(&ctx, tag, &mut progress).map(|n| json!({"notes": n}))
        }
    };
    match result {
        Ok(mut v) => {
            v["ok"] = json!(true);
            v["job"] = json!(job_name);
            v
        }
        Err(e) => job_failure(Some(job_name), &e),
    }
}

/// Result of a failed job: the error's key, which the completing tab shows;
/// an internal failure's detail goes to the log only.
fn job_failure(job: Option<&str>, e: &NotesError) -> JsonValue {
    crate::ui::log_error(e);
    json!({"ok": false, "job": job, "error": e.key()})
}
