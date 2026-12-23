// =============================================================================
// File: scheduler/mod.rs - schedules of the administrator
// Purpose: starts addon tools and flows at set times and keeps the history of
//          their runs. `calendar` knows when, `action` knows what, `store` holds
//          the rows; this file runs the loop and serves the screen.
// =============================================================================

pub mod action;
pub mod calendar;
pub mod store;
#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::addon::AddonManager;
use crate::db::{repository, DbPool};
use crate::flow_engine::dispatcher::FlowDispatcher;

use action::{AddonAction, ScheduledAction, Start};
pub use calendar::Rule;
pub use store::{ScheduledJob, ScheduledRun};
use store::{Taken, SYSTEM};

const DEFAULT_POLL_SECONDS: u64 = 30;
const DEFAULT_MAX_RUNTIME_SECONDS: i64 = 1800;
static SCHEDULER_STARTED: OnceLock<()> = OnceLock::new();

/// Why a schedule was not saved or a run did not start. The screen says a code
/// in the user's language.
#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("scheduler.{0}")]
    Refused(&'static str),
    /// What was started stopped at one of its steps.
    #[error("{reason}")]
    Step { step: FailedStep, reason: String },
    #[error("{0:#}")]
    Internal(#[from] anyhow::Error),
}

/// The step a run stopped at: the name its author gave it, if any, and its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedStep {
    pub label: Option<String>,
    pub kind: String,
}

/// One thing a schedule can start.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerAction {
    pub target_type: String,
    pub addon_id: String,
    pub action_id: String,
    pub display_name: String,
    pub description: String,
    pub parameters_schema: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertJobRequest {
    pub id: Option<String>,
    pub name: String,
    pub enabled: bool,
    pub target_type: String,
    #[serde(default)]
    pub target_addon_id: String,
    pub target_action_id: String,
    pub payload_json: String,
    pub schedule_kind: String,
    pub schedule_expr: String,
    pub timezone: String,
    pub max_runtime_seconds: Option<i64>,
    /// From now on the server asked starts it, instead of the present one.
    #[serde(default)]
    pub take_over: bool,
    /// Set by the server from the session, never by the screen.
    #[serde(default)]
    pub org_id: Option<String>,
}

/// A schedule as the screen shows it.
#[derive(Debug, Serialize)]
pub struct JobView {
    #[serde(flatten)]
    pub job: ScheduledJob,
    pub author_name: Option<String>,
    pub runs_here: bool,
    pub node_name: String,
    pub last_run: Option<ScheduledRun>,
}

/// Wall-clock budget of the auto-registered ingest-drain job. Large PDFs
/// (hundreds of pages -> thousands of chunks to embed) must not be cut in half,
/// and the drain is single-flight (`concurrency = skip`), so this is the longest
/// a legitimate run may take.
pub const INGEST_DRAIN_MAX_RUNTIME_SECS: i64 = 1800;

/// The addon-side reclaim window, MIRRORED BY HAND from
/// `tentaflow-core/addons/rag/src/lib.rs:738` (`STALE_RUNNING_SECS` in
/// `reclaim_stale_running_jobs`). Core cannot import it: the addon is a separate
/// wasm32 crate shipped as a bundle, and its `bundle_hash` gates approval - a
/// rebuild made only to export this number would take the addon offline until an
/// admin re-approves it. Anyone changing the addon constant MUST change this one
/// in the same commit; the const assert below is what makes forgetting it a
/// build failure rather than a silent production defect.
///
/// The ordering is the contract: the addon re-queues an ingest job whose
/// `running` row is older than its reclaim window and CLEANS UP the document's
/// artifacts on the way. If that window were ever shorter than the drain budget,
/// a run still legitimately embedding a large document would be reclaimed and
/// have its artifacts deleted mid-flight.
pub const ADDON_INGEST_RECLAIM_SECS: i64 = 2400;

const _: () = assert!(
    INGEST_DRAIN_MAX_RUNTIME_SECS < ADDON_INGEST_RECLAIM_SECS,
    "the addon reclaim window must outlast the drain job's max_runtime, or a \
     legitimately running drain is reclaimed and its artifacts cleaned mid-flight"
);

/// Keeps an interval job `ingest_drain` for every enabled addon that declares
/// the tool: an upload only queues the document and this job works the queue
/// off, so without it nothing would go on after a restart until someone made
/// the job by hand. The id is fixed, so there is one per addon; one run works
/// off the whole queue and the starts that fall into it are skipped.
pub fn ensure_addon_ingest_drain_schedules(db: &DbPool) -> Result<usize> {
    let mut ensured = 0;
    for (addon_id, manifest) in action::enabled_addons(db)? {
        if !manifest
            .tools
            .iter()
            .any(|tool| tool.name == "ingest_drain")
        {
            continue;
        }
        let id = format!("{addon_id}-ingest-drain-auto");
        let job = ScheduledJob {
            id: id.clone(),
            name: format!("{addon_id}: ingest drain (auto)"),
            enabled: true,
            target_type: AddonAction::KIND.into(),
            target_action_id: "ingest_drain".into(),
            payload_json: "{}".into(),
            schedule_kind: "interval".into(),
            schedule_expr: "30s".into(),
            timezone: "UTC".into(),
            max_runtime_seconds: INGEST_DRAIN_MAX_RUNTIME_SECS,
            created_by_user_id: Some(SYSTEM.into()),
            target_addon_id: addon_id,
            ..blank()
        };
        // Without a server: the loop takes a new one over (`store::plan`).
        let node_id = store::get(db, &id)?.and_then(|stored| stored.node_id);
        match store::save(db, ScheduledJob { node_id, ..job }, "", SYSTEM) {
            Ok(_) => ensured += 1,
            Err(error) => warn!("scheduler: the ingest job of '{id}' was not saved: {error:#}"),
        }
    }
    Ok(ensured)
}

/// A schedule with nothing chosen yet.
fn blank() -> ScheduledJob {
    let now = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    ScheduledJob {
        id: String::new(),
        name: String::new(),
        enabled: false,
        target_type: String::new(),
        target_addon_id: String::new(),
        target_action_id: String::new(),
        payload_json: String::new(),
        schedule_kind: String::new(),
        schedule_expr: String::new(),
        timezone: String::new(),
        next_run_at: None,
        max_runtime_seconds: DEFAULT_MAX_RUNTIME_SECONDS,
        retry_policy_json: json!({"max_attempts": 1, "backoff_seconds": 60}).to_string(),
        concurrency_policy: "skip".into(),
        created_by_user_id: None,
        org_id: None,
        node_id: None,
        created_at: now.clone(),
        updated_at: now,
    }
}

/// The next starts of a rule that is being typed.
pub fn preview(kind: &str, expression: &str, timezone: &str) -> Result<Vec<String>, ScheduleError> {
    let rule = read_rule(kind, expression, timezone)?;
    let starts = rule.preview(Utc::now(), 3);
    Ok(starts.iter().map(|at| at.to_rfc3339()).collect())
}

fn read_rule(kind: &str, expression: &str, timezone: &str) -> Result<Rule, ScheduleError> {
    Rule::parse(kind, expression, timezone).map_err(|_| ScheduleError::Refused("rule"))
}

#[derive(Clone)]
pub struct Scheduler {
    db: DbPool,
    node_id: Arc<str>,
    actions: Vec<Arc<dyn ScheduledAction>>,
}

impl Scheduler {
    pub fn new(
        db: DbPool,
        node_id: Arc<str>,
        addons: Option<Arc<AddonManager>>,
        flows: Option<Arc<FlowDispatcher>>,
    ) -> Self {
        let actions = action::actions(&db, addons, flows);
        Self {
            db,
            node_id,
            actions,
        }
    }

    fn action(&self, kind: &str) -> Result<&Arc<dyn ScheduledAction>, ScheduleError> {
        let mut actions = self.actions.iter();
        actions
            .find(|action| action.kind() == kind)
            .ok_or(ScheduleError::Refused("action"))
    }

    /// Starts the loop, once in a process.
    pub fn start(self) {
        if SCHEDULER_STARTED.set(()).is_err() {
            return;
        }
        match store::close_interrupted(&self.db) {
            Ok(0) => {}
            Ok(count) => tracing::info!("scheduler: {count} run(s) interrupted by a restart"),
            Err(error) => warn!("scheduler: interrupted runs were not closed: {error:#}"),
        }
        tokio::spawn(async move {
            loop {
                if let Err(error) = self.tick() {
                    warn!("scheduler poll failed: {error:#}");
                }
                tokio::time::sleep(Duration::from_secs(DEFAULT_POLL_SECONDS)).await;
            }
        });
    }

    fn tick(&self) -> Result<()> {
        let now = Utc::now();
        store::plan(&self.db, &self.node_id, now)?;
        for taken in store::take_due(&self.db, &self.node_id, now)? {
            let scheduler = self.clone();
            let author = taken.job.created_by_user_id.clone().unwrap_or_default();
            tokio::spawn(async move { scheduler.run(taken, author, false).await });
        }
        Ok(())
    }

    /// Does the work of a run on record and closes the record, whatever
    /// happens to the work.
    async fn run(&self, taken: Taken, user_id: String, by_hand: bool) {
        let Taken { job, run_id } = taken;
        let limit = Duration::from_secs(job.max_runtime_seconds.max(1) as u64);
        let cancel = CancellationToken::new();
        let start = Start {
            job: job.clone(),
            run_id: run_id.clone(),
            input: serde_json::from_str(&job.payload_json).unwrap_or(Value::Null),
            user_id: user_id.clone(),
            by_hand,
            cancel: cancel.clone(),
        };
        let action = self.action(&job.target_type).cloned();
        // A task of its own, so that a panic in the work ends as a failed run
        // and not as one that blocks its schedule for good.
        let mut work = tokio::spawn(async move {
            if start.user_id.is_empty() {
                return Err(ScheduleError::Refused("no_right"));
            }
            action?.run(start).await
        });
        let (status, result, error) = match tokio::time::timeout(limit, &mut work).await {
            Ok(Ok(Ok(value))) => ("success", Some(value), None),
            Ok(Ok(Err(error))) => {
                let step = match &error {
                    ScheduleError::Step { step, .. } => Some(json!({ "failed_step": step })),
                    _ => None,
                };
                ("failed", step, Some(error.to_string()))
            }
            Ok(Err(error)) => ("failed", None, Some(error.to_string())),
            Err(_) => {
                cancel.cancel();
                work.abort();
                ("timeout", None, None)
            }
        };
        let result = result
            .filter(|value| !value.is_null())
            .map(|value| value.to_string());
        let closed = store::finish_run(
            &self.db,
            &run_id,
            status,
            result.as_deref(),
            error.as_deref(),
        );
        if let Err(error) = closed {
            warn!(run = %run_id, "scheduler: the end of a run was not recorded: {error:#}");
        }
        let _ = repository::log_audit(
            &self.db,
            Some(user_id.as_str()).filter(|id| !id.is_empty()),
            Some(job.target_addon_id.as_str()).filter(|id| !id.is_empty()),
            "scheduler.run",
            Some(&job.id),
            Some(&format!(
                "job='{}' action='{}' status='{status}'",
                job.name, job.target_action_id
            )),
            None,
            None,
        );
    }

    /// Starts a schedule now, with the rights of `user_id`, and does not wait
    /// for the end.
    pub fn run_now(&self, job_id: &str, user_id: &str) -> Result<ScheduledRun, ScheduleError> {
        let job = store::get(&self.db, job_id)?.ok_or(ScheduleError::Refused("missing"))?;
        if job
            .node_id
            .as_deref()
            .is_some_and(|id| id != &*self.node_id)
        {
            return Err(ScheduleError::Refused("other_server"));
        }
        let run = store::take_by_hand(&self.db, job_id)?.ok_or(ScheduleError::Refused("busy"))?;
        let taken = Taken {
            job,
            run_id: run.id.clone(),
        };
        let (scheduler, user_id) = (self.clone(), user_id.to_string());
        tokio::spawn(async move { scheduler.run(taken, user_id, true).await });
        Ok(run)
    }

    pub fn choices(&self) -> Result<Vec<SchedulerAction>> {
        let mut found = Vec::new();
        for action in &self.actions {
            found.extend(action.choices()?);
        }
        Ok(found)
    }

    pub fn list(&self, node_name: impl Fn(&str) -> String) -> Result<Vec<JobView>> {
        let view = |job: ScheduledJob| {
            let author = job.created_by_user_id.as_deref();
            let author = author.filter(|id| *id != SYSTEM);
            Ok(JobView {
                author_name: match author {
                    Some(id) => {
                        let user = repository::get_user_account_by_id(&self.db, id)?;
                        user.map(|user| match user.display_name.trim() {
                            "" => user.username,
                            name => name.to_string(),
                        })
                    }
                    None => None,
                },
                runs_here: job.node_id.as_deref().is_none_or(|id| id == &*self.node_id),
                node_name: node_name(job.node_id.as_deref().unwrap_or(&self.node_id)),
                last_run: store::runs(&self.db, &job.id, 1)?.pop(),
                job,
            })
        };
        store::list(&self.db)?.into_iter().map(view).collect()
    }

    pub fn save(
        &self,
        mut request: UpsertJobRequest,
        user_id: &str,
    ) -> Result<ScheduledJob, ScheduleError> {
        let before = match request.id.take() {
            Some(id) => store::get(&self.db, &id)?.ok_or(ScheduleError::Refused("missing"))?,
            None => ScheduledJob {
                id: uuid::Uuid::new_v4().to_string(),
                ..blank()
            },
        };
        self.write(request, before, user_id)
    }

    /// Writes a schedule that comes from another server, under the id it has
    /// there. A new one is switched off, so nothing starts before someone has
    /// looked at it; one that is here keeps its switch and its server. Either
    /// way it works from now on with the rights of `user_id`.
    pub fn bring(
        &self,
        id: &str,
        request: UpsertJobRequest,
        user_id: &str,
    ) -> Result<ScheduledJob, ScheduleError> {
        let before = store::get(&self.db, id)?;
        if before
            .as_ref()
            .is_some_and(|here| Some(here.org_id()) != request.org_id.as_deref())
        {
            return Err(ScheduleError::Refused("id_taken"));
        }
        let before = before.unwrap_or_else(|| ScheduledJob {
            id: id.to_string(),
            ..blank()
        });
        let request = UpsertJobRequest {
            enabled: before.enabled,
            take_over: false,
            ..request
        };
        self.write(request, before, user_id)
    }

    /// Replaces `before`, which is blank for a new schedule.
    fn write(
        &self,
        request: UpsertJobRequest,
        before: ScheduledJob,
        user_id: &str,
    ) -> Result<ScheduledJob, ScheduleError> {
        let name = request.name.trim();
        if name.is_empty() || name.chars().count() > 128 {
            return Err(ScheduleError::Refused("name"));
        }
        let input: Value = serde_json::from_str(&request.payload_json)
            .map_err(|_| ScheduleError::Refused("input"))?;
        let rule = read_rule(
            &request.schedule_kind,
            &request.schedule_expr,
            &request.timezone,
        )?;
        if request.enabled && matches!(rule, Rule::Once(at) if at <= Utc::now()) {
            return Err(ScheduleError::Refused("past"));
        }
        let action = self.action(&request.target_type)?;
        if before.is_system() {
            return Err(ScheduleError::Refused("system"));
        }
        let owner = before.node_id.clone().filter(|_| !request.take_over);
        let limit = request.max_runtime_seconds;
        let job = ScheduledJob {
            name: name.to_string(),
            enabled: request.enabled,
            target_type: request.target_type,
            target_addon_id: request.target_addon_id,
            target_action_id: request.target_action_id,
            payload_json: request.payload_json,
            schedule_kind: request.schedule_kind,
            schedule_expr: request.schedule_expr,
            timezone: request.timezone,
            max_runtime_seconds: limit
                .unwrap_or(DEFAULT_MAX_RUNTIME_SECONDS)
                .clamp(1, 86_400),
            created_by_user_id: Some(user_id.to_string()),
            org_id: before.org_id.clone().or(request.org_id),
            node_id: Some(owner.unwrap_or_else(|| self.node_id.to_string())),
            updated_at: blank().updated_at,
            ..before
        };
        action.check(&job, &input)?;
        Ok(store::save(&self.db, job, &self.node_id, user_id)?)
    }

    pub fn delete(&self, job_id: &str, user_id: &str) -> Result<()> {
        store::delete(&self.db, job_id, user_id)
    }

    pub fn runs(&self, job_id: &str, limit: i64) -> Result<Vec<ScheduledRun>> {
        store::runs(&self.db, job_id, limit)
    }
}
