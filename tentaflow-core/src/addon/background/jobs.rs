// ===== File: addon/background/jobs.rs - user-scoped background jobs started from a panel =====
//
// A panel action has 2 s (a `stream` action 120 s); work that takes longer - a
// batch scan, deleting a large collection, probing cameras - is handed to a
// JOB. The action calls `job_start_v1` and returns; the host runs the addon's
// own `job.<name>` handler on a pooled worker of the same addon instance:
//
// - as the user whose call started it, with that user's permissions, exactly
//   like that user's action would run (`AddonManager::call_job`). The user is
//   taken from the starting call's provenance, never from the addon's input;
// - outside the panel's lane, so the panel keeps answering while it runs;
// - under its own deadline (`JOB_DEADLINE`) and per-user / per-addon caps on
//   running and queued jobs;
// - reporting to the panel that started it: its UI messages are stamped like
//   background work of that connection (no correlation, basis = the later of
//   the starting intent and the last intent the connection completed when the
//   job started) and go to that connection's panel instance only;
// - optionally ending in a host-only completion action of that panel, run on
//   the panel's lane like a stream's `on_complete`, with `{job_id, status,
//   result, __host_completion: true}`. From the start until it has run, the
//   browser cannot call that action (`HostCompletions`).
//
// Closing the panel or the tab does NOT cancel a job (a delete must finish);
// its UI messages are then refused and its completion is not run. Only
// `job_cancel_v1` by the same user of the same addon cancels it: a queued job
// is dropped without a completion, a running one is cut off (desktop: an
// epoch interrupt of its worker, which is then discarded; mobile: at its own
// `job_state_v1` check) and its completion runs once with `cancelled`. Jobs
// live in memory: a node restart loses queued and running jobs without a
// completion.
//
// Example (from a UI action, through the SDK):
//   let id = tentaflow_addon_sdk::job_start("delete-collection", &params, Some("deleted"))?;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::{CborMap, Value};

use crate::addon::errors::AbiError;
use crate::addon::ui_session::{
    global_registry, CompletionClaim, LaneTicket, SessionRegistry, SupersedeKey, UiCallKind, UiCallStamp,
    HOST_COMPLETION_PARAM,
};
use crate::addon::ui_stream::check_completion_action;
use crate::addon::{
    AddonCallProvenance, AddonManager, CallDeadlineExceeded, CallIdentity, CallInterrupt, CallLimit,
};
use crate::dispatch::ui_lanes::{self, LaneJob, LaneKey, UiLanes};

/// How long one job may run. Batch work in the addons that need jobs (a
/// conflict scan calling a model per item, deleting a collection with its
/// vectors, probing a dozen cameras with network timeouts) takes minutes;
/// ten covers that with margin while a job that hangs still ends. Work that
/// needs longer is split by the addon into jobs that resume from a cursor.
pub const JOB_DEADLINE: Duration = Duration::from_secs(10 * 60);

/// Jobs one user may have running at once in one addon. One keeps a user's
/// batch from taking every worker of the addon from the other users.
pub const MAX_RUNNING_PER_USER: usize = 1;

/// Jobs running at once in one addon, all users together. A job holds a
/// pooled worker for its whole run; two leave the rest of the pool to panels.
pub const MAX_RUNNING_PER_ADDON: usize = 2;

/// Jobs one user may have waiting in one addon.
pub const MAX_QUEUED_PER_USER: usize = 8;

/// Jobs waiting in one addon, all users together.
pub const MAX_QUEUED_PER_ADDON: usize = 32;

/// Largest encoded params a job takes. Params name what to work on; the data
/// itself stays in the addon's storage.
pub const MAX_JOB_PARAMS_BYTES: usize = 1024 * 1024;

/// Core calls the addon's tool `job.<name>`: a browser action reaches only
/// `ui.<panel>.<action>` tools, so it can never call a job handler itself.
pub const JOB_TOOL_PREFIX: &str = "job.";

/// Param the host adds to the job handler's params.
pub const JOB_ID_PARAM: &str = "__job_id";

/// Param of a UI action carrying the host-validated panel epoch.
const PANEL_EPOCH_PARAM: &str = "__panel_epoch";

/// The completion runs behind whatever the page sent before the job ended,
/// and supersedes no browser call of the panel.
const COMPLETION_LANE: ActionLane = ActionLane::Serial;

/// Caps and deadline of a [`JobRunner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobLimits {
    pub deadline: Duration,
    pub running_per_user: usize,
    pub running_per_addon: usize,
    pub queued_per_user: usize,
    pub queued_per_addon: usize,
}

impl Default for JobLimits {
    fn default() -> Self {
        Self {
            deadline: JOB_DEADLINE,
            running_per_user: MAX_RUNNING_PER_USER,
            running_per_addon: MAX_RUNNING_PER_ADDON,
            queued_per_user: MAX_QUEUED_PER_USER,
            queued_per_addon: MAX_QUEUED_PER_ADDON,
        }
    }
}

/// How a job ended on its own, as its completion action sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Ok,
    Error,
    /// The job ran past its deadline. Its result is dropped even when the
    /// handler returned one later.
    TimedOut,
    /// `job_cancel_v1` cancelled the running job. Its result is dropped even
    /// when the handler returned one.
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A live job as its own handler sees it (`job_state_v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// `job_cancel_v1` was called: the handler should stop.
    Cancelled,
    /// The deadline passed: the handler should stop.
    TimedOut,
}

/// A job as `job_start_v1` asks for it. `user_id` and `origin` come from the
/// starting call's provenance; the rest is the addon's input.
#[derive(Debug, Clone)]
pub struct JobRequest {
    pub addon_id: String,
    pub user_id: String,
    pub name: String,
    pub params: Value,
    pub on_complete: Option<String>,
    /// Stamp of the call that started the job.
    pub origin: UiCallStamp,
}

/// One run of a job handler, handed to a [`JobExecutor`].
#[derive(Debug, Clone)]
pub struct JobCall {
    pub job_id: String,
    pub addon_id: String,
    pub user_id: String,
    /// `job.<name>`.
    pub tool: String,
    /// The addon's params with [`JOB_ID_PARAM`] added.
    pub params: CborMap,
    /// Routes the job's UI messages to the starting panel instance.
    pub stamp: UiCallStamp,
    /// Wall-clock limit of the handler (desktop: an epoch trap ends it).
    pub deadline: Duration,
    /// Raised by `job_cancel_v1` (desktop: an epoch trap ends the handler).
    pub interrupt: CallInterrupt,
}

impl JobCall {
    /// Provenance of the handler call: background UI work of the starting
    /// connection, correlated by the job id.
    pub fn provenance(&self) -> AddonCallProvenance {
        AddonCallProvenance::ui(self.stamp.clone()).with_correlation_id(Some(self.job_id.clone()))
    }
}

/// Runs job handlers and completion actions in an addon instance.
pub trait JobExecutor: Send + Sync {
    /// Runs the job handler; blocks for as long as it takes.
    fn run(&self, call: JobCall) -> anyhow::Result<Value>;

    /// Runs the completion action `tool` (`ui.<panel>.<action>`) for `user_id`
    /// with the given stamp.
    fn run_completion(
        &self,
        addon_id: &str,
        tool: &str,
        params: CborMap,
        user_id: &str,
        stamp: UiCallStamp,
    ) -> anyhow::Result<()>;
}

impl AddonManager {
    /// Runs a job handler as the job's user, under the same permission check
    /// and on the same worker pool as that user's panel action.
    pub(crate) fn call_job(&self, call: JobCall) -> anyhow::Result<Value> {
        let provenance = call.provenance();
        self.call_tool_inner(
            &call.addon_id,
            &call.tool,
            call.params,
            CallIdentity::User(&call.user_id),
            false,
            provenance,
            None,
            // The starting call's organization: the job runs on an
            // executor of the same one.
            &call.stamp.org_id,
            CallLimit {
                deadline: Some(call.deadline),
                interrupt: Some(call.interrupt),
            },
        )
    }
}

/// The executor of this process: the addon manager registered for background
/// runs ([`super::set_manager`]).
struct ManagerExecutor;

impl ManagerExecutor {
    fn manager() -> anyhow::Result<Arc<AddonManager>> {
        super::manager().ok_or_else(|| anyhow::anyhow!("addon manager not available"))
    }
}

impl JobExecutor for ManagerExecutor {
    fn run(&self, call: JobCall) -> anyhow::Result<Value> {
        Self::manager()?.call_job(call)
    }

    fn run_completion(
        &self,
        addon_id: &str,
        tool: &str,
        params: CborMap,
        user_id: &str,
        stamp: UiCallStamp,
    ) -> anyhow::Result<()> {
        Self::manager()?
            .call_ui_action(addon_id, tool, params, user_id, stamp)
            .map(|_| ())
    }
}

/// The job runner of this process (process-wide sessions and lanes).
pub fn global() -> &'static Arc<JobRunner> {
    static RUNNER: OnceLock<Arc<JobRunner>> = OnceLock::new();
    RUNNER.get_or_init(|| {
        JobRunner::new(
            Arc::new(ManagerExecutor),
            None,
            Arc::clone(ui_lanes::global()),
            JobLimits::default(),
        )
    })
}

// =============================================================================
// Job table
// =============================================================================

struct Pending {
    request: JobRequest,
    params: CborMap,
    runtime: tokio::runtime::Handle,
    /// Keeps `on_complete` a host-only action until the completion has run
    /// or will not run.
    completion: Option<Arc<CompletionClaim>>,
}

enum Phase {
    Queued(Box<Pending>),
    Running {
        watchdog: Option<tokio::task::AbortHandle>,
    },
}

struct Entry {
    org_id: String,
    addon_id: String,
    user_id: String,
    /// Superseded on cancel and at the deadline: the job's UI messages are
    /// refused from then on.
    ticket: Arc<LaneTicket>,
    /// Raised on cancel of the running job: cuts its handler off.
    interrupt: CallInterrupt,
    phase: Phase,
    cancelled: bool,
    timed_out: bool,
}

impl Entry {
    fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }
}

#[derive(Default)]
struct Table {
    entries: HashMap<String, Entry>,
    /// Queued job ids, oldest first.
    queue: VecDeque<String>,
}

impl Table {
    fn count(&self, addon_id: &str, user_id: Option<&str>, running: bool) -> usize {
        self.entries
            .values()
            .filter(|e| {
                e.addon_id == addon_id
                    && user_id.is_none_or(|u| e.user_id == u)
                    && e.is_running() == running
            })
            .count()
    }

    fn may_run(&self, addon_id: &str, user_id: &str, limits: &JobLimits) -> bool {
        self.count(addon_id, Some(user_id), true) < limits.running_per_user
            && self.count(addon_id, None, true) < limits.running_per_addon
    }

    fn may_queue(&self, addon_id: &str, user_id: &str, limits: &JobLimits) -> bool {
        self.count(addon_id, Some(user_id), false) < limits.queued_per_user
            && self.count(addon_id, None, false) < limits.queued_per_addon
    }

    /// Moves the oldest queued jobs that fit the caps to running.
    fn take_runnable(&mut self, limits: &JobLimits) -> Vec<Launch> {
        let mut launched = Vec::new();
        let mut index = 0;
        while index < self.queue.len() {
            let id = &self.queue[index];
            let fits = self
                .entries
                .get(id)
                .is_some_and(|e| self.may_run(&e.addon_id, &e.user_id, limits));
            if !fits {
                index += 1;
                continue;
            }
            let Some(id) = self.queue.remove(index) else {
                break;
            };
            let Some(entry) = self.entries.get_mut(&id) else {
                continue;
            };
            let phase = std::mem::replace(&mut entry.phase, Phase::Running { watchdog: None });
            if let Phase::Queued(pending) = phase {
                launched.push(Launch {
                    job_id: id,
                    pending,
                    ticket: Arc::clone(&entry.ticket),
                    interrupt: entry.interrupt.clone(),
                });
            }
        }
        launched
    }
}

/// A job leaving the queue for a worker.
struct Launch {
    job_id: String,
    pending: Box<Pending>,
    ticket: Arc<LaneTicket>,
    interrupt: CallInterrupt,
}

/// How a running job's slot was given back.
#[derive(Debug, Clone, Copy, Default)]
struct Ending {
    cancelled: bool,
    timed_out: bool,
}

/// Frees the job's slot when the handler returns, also when it panics, so a
/// crashing handler cannot hold a cap forever.
struct SlotGuard {
    runner: Option<Arc<JobRunner>>,
    job_id: String,
}

impl SlotGuard {
    fn release(mut self) -> Ending {
        match self.runner.take() {
            Some(runner) => runner.finish(&self.job_id),
            None => Ending::default(),
        }
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Some(runner) = self.runner.take() {
            runner.finish(&self.job_id);
        }
    }
}

// =============================================================================
// JobRunner
// =============================================================================

/// Admits, runs, cancels and reports user-scoped jobs.
pub struct JobRunner {
    executor: Arc<dyn JobExecutor>,
    /// `None` = the process-wide registry.
    sessions: Option<Arc<SessionRegistry>>,
    lanes: Arc<UiLanes>,
    limits: JobLimits,
    table: Mutex<Table>,
}

impl JobRunner {
    pub fn new(
        executor: Arc<dyn JobExecutor>,
        sessions: Option<Arc<SessionRegistry>>,
        lanes: Arc<UiLanes>,
        limits: JobLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            executor,
            sessions,
            lanes,
            limits,
            table: Mutex::new(Table::default()),
        })
    }

    fn sessions(&self) -> Option<&SessionRegistry> {
        match &self.sessions {
            Some(sessions) => Some(sessions),
            None => global_registry().map(|r| r.as_ref()),
        }
    }

    /// Admits a job and returns its id at once; the job runs now or when a
    /// running one of the same addon ends.
    ///
    /// Refused with `Operation` when the starting call is not a browser
    /// action, RPC, panel open or completion of this connection (a job cannot start
    /// a job), was superseded, or its connection, user or panel instance no
    /// longer match; for a malformed name or `on_complete`, an `on_complete`
    /// the panel declares, params that are not a map with distinct text keys
    /// or use a `__` key, or no async runtime. `PayloadTooLarge` over
    /// [`MAX_JOB_PARAMS_BYTES`]; `QuotaExceeded` when the user or the addon
    /// has the most running AND queued jobs it may have.
    pub fn start(self: &Arc<Self>, request: JobRequest) -> Result<String, AbiError> {
        let origin = &request.origin;
        let can_start = match origin.kind {
            UiCallKind::Action | UiCallKind::ServerCall | UiCallKind::PanelOpen
            | UiCallKind::StreamCompletion => true,
            UiCallKind::AuthReplay | UiCallKind::Background => false,
        };
        if !can_start || origin.ticket.is_superseded() {
            return Err(AbiError::Operation);
        }
        check_completion_action(&request.name)?;
        if let Some(action_id) = &request.on_complete {
            check_completion_action(action_id)?;
        }
        let params = parse_params(&request.params)?;
        let completion = self.check_origin(&request)?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| AbiError::Operation)?;

        let job_id = format!("job-{}", uuid::Uuid::new_v4().simple());
        let pending = Box::new(Pending {
            request,
            params,
            runtime,
            completion,
        });
        let ticket = LaneTicket::new();
        if let Some(pin) = pending.request.origin.ticket.pinned() {
            ticket.pin(pin);
        }
        let org_id = pending.request.origin.org_id.clone();
        let interrupt = CallInterrupt::default();
        let (addon_id, user_id) = (
            pending.request.addon_id.clone(),
            pending.request.user_id.clone(),
        );
        let launch = {
            let mut table = self.table.lock();
            let (phase, launch) = if table.may_run(&addon_id, &user_id, &self.limits) {
                let launch = Launch {
                    job_id: job_id.clone(),
                    pending,
                    ticket: Arc::clone(&ticket),
                    interrupt: interrupt.clone(),
                };
                (Phase::Running { watchdog: None }, Some(launch))
            } else if table.may_queue(&addon_id, &user_id, &self.limits) {
                table.queue.push_back(job_id.clone());
                (Phase::Queued(pending), None)
            } else {
                return Err(AbiError::QuotaExceeded);
            };
            table.entries.insert(
                job_id.clone(),
                Entry {
                    org_id,
                    addon_id: addon_id.clone(),
                    user_id,
                    ticket,
                    interrupt,
                    phase,
                    cancelled: false,
                    timed_out: false,
                },
            );
            launch
        };
        tracing::debug!(addon = %addon_id, job = %job_id, queued = launch.is_none(), "job admitted");
        if let Some(launch) = launch {
            self.launch(launch);
        }
        Ok(job_id)
    }

    /// The starting call's connection must still be the user's, with the
    /// panel open under the call's epoch, and must not declare `on_complete`
    /// (the browser could call a declared action with any params). Returns
    /// the claim that keeps `on_complete` from the browser from now on.
    fn check_origin(&self, request: &JobRequest) -> Result<Option<Arc<CompletionClaim>>, AbiError> {
        let origin = &request.origin;
        let sessions = self.sessions().ok_or(AbiError::Operation)?;
        let connection = sessions
            .get(origin.connection_id)
            .ok_or(AbiError::Operation)?;
        if !connection.belongs_to(&request.user_id, &origin.org_id) {
            return Err(AbiError::Operation);
        }
        let session = connection.lock();
        session
            .panel_at_epoch(&request.addon_id, &origin.panel_id, origin.panel_epoch)
            .map_err(|_| AbiError::Operation)?;
        let Some(action_id) = &request.on_complete else {
            return Ok(None);
        };
        if session
            .validate_action(&request.addon_id, &origin.panel_id, action_id)
            .is_ok()
        {
            return Err(AbiError::Operation);
        }
        Ok(Some(sessions.completions().claim(
            &origin.org_id,
            &request.addon_id,
            &request.user_id,
            &origin.panel_id,
            action_id,
        )))
    }

    /// Cancels a job of `addon_id` started by `user_id`. A queued job is
    /// dropped and runs no completion. A running one is marked cancelled, its
    /// UI messages are refused and its handler is cut off: on desktop the
    /// interrupt traps the guest at its next epoch check (within one epoch
    /// tick of guest code; a blocking host call runs to its end first) and
    /// the worker is discarded; on mobile the handler sees `Cancelled` through
    /// `job_state_v1` and stops at its own check (or at the deadline). Once
    /// the handler has returned, the completion runs once with `cancelled`.
    /// A job of another user or addon, or one already ended or cancelled, is
    /// `NotFound`, so a caller learns nothing about jobs it does not own.
    pub fn cancel(&self, org_id: &str, addon_id: &str, user_id: &str, job_id: &str) -> AbiError {
        let mut table = self.table.lock();
        let owned = table.entries.get(job_id).is_some_and(|e| {
            e.org_id == org_id && e.addon_id == addon_id && e.user_id == user_id && !e.cancelled
        });
        if !owned {
            return AbiError::NotFound;
        }
        let queued = table.entries.get(job_id).is_some_and(|e| !e.is_running());
        if queued {
            table.entries.remove(job_id);
            table.queue.retain(|id| id != job_id);
        } else if let Some(entry) = table.entries.get_mut(job_id) {
            entry.cancelled = true;
            entry.ticket.supersede();
            entry.interrupt.raise();
        }
        drop(table);
        tracing::info!(addon = %addon_id, job = %job_id, queued, "job cancelled");
        AbiError::Ok
    }

    /// State of the job a handler call belongs to: the call's correlation id
    /// names the job, and the job must be the calling addon's and user's.
    /// `None` for a call that is not a running job.
    pub fn state_of_call(
        &self,
        addon_id: &str,
        user_id: Option<&str>,
        provenance: &AddonCallProvenance,
    ) -> Option<JobState> {
        let stamp = provenance.ui.as_ref()?;
        match stamp.kind {
            UiCallKind::Background => {}
            UiCallKind::Action
            | UiCallKind::PanelOpen
            | UiCallKind::ServerCall
            | UiCallKind::AuthReplay
            | UiCallKind::StreamCompletion => return None,
        }
        let job_id = provenance.correlation_id.as_deref()?;
        let table = self.table.lock();
        let entry = table.entries.get(job_id)?;
        if entry.org_id != stamp.org_id
            || entry.addon_id != addon_id
            || Some(entry.user_id.as_str()) != user_id
            || !Arc::ptr_eq(&entry.ticket, &stamp.ticket)
            || !entry.is_running()
        {
            return None;
        }
        Some(if entry.cancelled {
            JobState::Cancelled
        } else if entry.timed_out {
            JobState::TimedOut
        } else {
            JobState::Running
        })
    }

    fn launch(self: &Arc<Self>, launch: Launch) {
        let Launch {
            job_id,
            pending,
            ticket,
            interrupt,
        } = launch;
        let runtime = pending.runtime.clone();
        let weak: Weak<Self> = Arc::downgrade(self);
        let expiring = job_id.clone();
        let deadline = self.limits.deadline;
        let watchdog = runtime.spawn(async move {
            tokio::time::sleep(deadline).await;
            if let Some(runner) = weak.upgrade() {
                runner.expire(&expiring);
            }
        });
        if let Some(entry) = self.table.lock().entries.get_mut(&job_id) {
            entry.phase = Phase::Running {
                watchdog: Some(watchdog.abort_handle()),
            };
        }
        let runner = Arc::clone(self);
        runtime.spawn_blocking(move || runner.run(job_id, pending, ticket, interrupt));
    }

    /// The deadline passed while the handler still runs: its UI messages are
    /// refused from now on and it ends as `timed_out`.
    fn expire(&self, job_id: &str) {
        let mut table = self.table.lock();
        if let Some(entry) = table.entries.get_mut(job_id) {
            if entry.is_running() && !entry.cancelled {
                entry.timed_out = true;
                entry.ticket.supersede();
                tracing::warn!(addon = %entry.addon_id, job = %job_id, "job passed its deadline");
            }
        }
    }

    /// Body of a job on a blocking thread.
    fn run(
        self: Arc<Self>,
        job_id: String,
        pending: Box<Pending>,
        ticket: Arc<LaneTicket>,
        interrupt: CallInterrupt,
    ) {
        let Pending {
            request,
            params,
            completion,
            ..
        } = *pending;
        let guard = SlotGuard {
            runner: Some(Arc::clone(&self)),
            job_id: job_id.clone(),
        };
        let call = JobCall {
            job_id: job_id.clone(),
            addon_id: request.addon_id.clone(),
            user_id: request.user_id.clone(),
            tool: format!("{JOB_TOOL_PREFIX}{}", request.name),
            params: with_job_id(params, &job_id),
            stamp: self.job_stamp(&request.origin, ticket),
            deadline: self.limits.deadline,
            interrupt,
        };
        let started = Instant::now();
        let result = self.executor.run(call);
        let took = started.elapsed();
        let ending = guard.release();

        // A cancel wins over the deadline and over a result the handler
        // returned after the cancel: the caller was told the job is cancelled.
        let (status, result, error) = match result {
            _ if ending.cancelled => (JobStatus::Cancelled, Value::Null, None),
            _ if ending.timed_out => (JobStatus::TimedOut, Value::Null, None),
            // The epoch trap may end the handler a moment before the watchdog
            // marks the job.
            Err(e) if e.downcast_ref::<CallDeadlineExceeded>().is_some() => {
                (JobStatus::TimedOut, Value::Null, None)
            }
            Ok(value) => (JobStatus::Ok, value, None),
            Err(e) => (JobStatus::Error, Value::Null, Some(e.to_string())),
        };
        // The handler's result and error may quote user content: ids,
        // status and sizes only.
        tracing::info!(
            addon = %request.addon_id,
            job = %job_id,
            status = status.as_str(),
            elapsed_ms = took.as_millis() as u64,
            error_bytes = error.as_ref().map_or(0, String::len),
            "job ended"
        );
        self.submit_completion(&request, &job_id, status, result, error, completion);
    }

    /// Takes a running job out of the table, starts the queued jobs that fit
    /// now and returns how the job had been marked.
    fn finish(self: &Arc<Self>, job_id: &str) -> Ending {
        let (ending, launches) = {
            let mut table = self.table.lock();
            let ending = match table.entries.remove(job_id) {
                Some(entry) => {
                    if let Phase::Running {
                        watchdog: Some(watchdog),
                    } = &entry.phase
                    {
                        watchdog.abort();
                    }
                    Ending {
                        cancelled: entry.cancelled,
                        timed_out: entry.timed_out,
                    }
                }
                None => Ending::default(),
            };
            (ending, table.take_runnable(&self.limits))
        };
        for launch in launches {
            self.launch(launch);
        }
        ending
    }

    /// Stamp of the job's own UI messages: the starting connection's panel
    /// instance, no correlation, and as basis the later of the starting
    /// intent and the last intent the connection completed before the job
    /// started - never below the starting action, whose slot and paths the
    /// job reports to, and never below an action that completed before the
    /// job read its data.
    fn job_stamp(&self, origin: &UiCallStamp, ticket: Arc<LaneTicket>) -> UiCallStamp {
        let completed = self
            .sessions()
            .and_then(|r| r.get(origin.connection_id))
            .map_or(0, |c| c.lock().last_completed_intent());
        UiCallStamp {
            connection_id: origin.connection_id,
            org_id: origin.org_id.clone(),
            panel_id: origin.panel_id.clone(),
            panel_epoch: origin.panel_epoch,
            intent: origin.intent.max(completed),
            kind: UiCallKind::Background,
            lane: COMPLETION_LANE,
            supersede_key: None,
            ticket,
        }
    }

    /// Queues the completion action on the starting panel's lane. A panel
    /// closed or reopened since the start gets nothing. The lane job holds
    /// the claim, so the action stays host-only until it ran or was dropped.
    fn submit_completion(
        self: &Arc<Self>,
        request: &JobRequest,
        job_id: &str,
        status: JobStatus,
        result: Value,
        error: Option<String>,
        completion: Option<Arc<CompletionClaim>>,
    ) {
        let Some(action_id) = request.on_complete.clone() else {
            return;
        };
        if !self.panel_still_open(request) {
            tracing::debug!(addon = %request.addon_id, job = %job_id, "job completion skipped: panel gone");
            return;
        }
        let params = completion_params(job_id, status, result, error, request.origin.panel_epoch);
        let ticket = LaneTicket::new();
        if let Some(pin) = request.origin.ticket.pinned() {
            ticket.pin(pin);
        }
        let run_ticket = Arc::clone(&ticket);
        let runner = Arc::clone(self);
        let run_request = request.clone();
        let run_action = action_id.clone();
        let (addon_id, job) = (request.addon_id.clone(), job_id.to_owned());
        let reject_claim = completion.clone();
        self.lanes.submit(
            LaneKey {
                addon_id: request.addon_id.clone(),
                user_id: request.user_id.clone(),
                panel_id: request.origin.panel_id.clone(),
            },
            LaneJob {
                connection_id: request.origin.connection_id,
                supersede_key: Some(SupersedeKey::Action(action_id)),
                lane: COMPLETION_LANE,
                // Core's own job: admitted against the lane's host reserve.
                host_only: true,
                ticket,
                run: Box::new(move || {
                    runner.run_completion(&run_request, &run_action, params, run_ticket);
                    drop(completion);
                }),
                // No browser request waits for it, so there is nobody to answer.
                reject: Box::new(move |why| {
                    tracing::debug!(addon = %addon_id, job = %job, ?why, "job completion not run");
                    drop(reject_claim);
                }),
            },
        );
    }

    fn panel_still_open(&self, request: &JobRequest) -> bool {
        let origin = &request.origin;
        self.sessions()
            .and_then(|r| r.get(origin.connection_id))
            .is_some_and(|c| {
                c.belongs_to(&request.user_id, &origin.org_id)
                    && c.lock()
                        .panel_at_epoch(&request.addon_id, &origin.panel_id, origin.panel_epoch)
                        .is_ok()
            })
    }

    /// Lane job of a completion: the host-only action, stamped like a stream
    /// completion (no correlation, no ack) with the later of the starting
    /// intent and the last completed one as basis.
    fn run_completion(
        &self,
        request: &JobRequest,
        action_id: &str,
        params: CborMap,
        ticket: Arc<LaneTicket>,
    ) {
        if ticket.is_superseded() || !self.panel_still_open(request) {
            return;
        }
        let origin = &request.origin;
        let completed = self
            .sessions()
            .and_then(|r| r.get(origin.connection_id))
            .map_or(0, |c| c.lock().last_completed_intent());
        let stamp = UiCallStamp {
            connection_id: origin.connection_id,
            org_id: origin.org_id.clone(),
            panel_id: origin.panel_id.clone(),
            panel_epoch: origin.panel_epoch,
            intent: origin.intent.max(completed),
            kind: UiCallKind::StreamCompletion,
            lane: COMPLETION_LANE,
            supersede_key: Some(SupersedeKey::Action(action_id.to_owned())),
            ticket,
        };
        let tool = format!("ui.{}.{}", origin.panel_id, action_id);
        let started = Instant::now();
        let result =
            self.executor
                .run_completion(&request.addon_id, &tool, params, &request.user_id, stamp);
        let took = started.elapsed();
        ui_lanes::record_handler_duration("ui_job_completion", &request.addon_id, action_id, took);
        if let Err(e) = result {
            tracing::error!(
                tool = %tool,
                elapsed_ms = took.as_millis() as u64,
                error_bytes = e.to_string().len(),
                "job completion failed"
            );
        }
    }
}

/// Params of a job handler: a map with distinct text keys and no
/// host-reserved (`__`) key, at most [`MAX_JOB_PARAMS_BYTES`] encoded.
fn parse_params(params: &Value) -> Result<CborMap, AbiError> {
    if minicbor::len(params) > MAX_JOB_PARAMS_BYTES {
        return Err(AbiError::PayloadTooLarge);
    }
    let Value::Map(entries) = params else {
        return Err(AbiError::Operation);
    };
    let mut seen = std::collections::HashSet::with_capacity(entries.len());
    entries
        .iter()
        .map(|(key, value)| match key {
            Value::Text(key) if !key.starts_with("__") && seen.insert(key.as_str()) => {
                Ok((key.clone(), value.clone()))
            }
            _ => Err(AbiError::Operation),
        })
        .collect::<Result<_, _>>()
        .map(CborMap)
}

fn with_job_id(mut params: CborMap, job_id: &str) -> CborMap {
    params
        .0
        .push((JOB_ID_PARAM.to_owned(), Value::Text(job_id.to_owned())));
    params
}

/// Params of a completion action: `job_id`, `status`, `result` (`null` unless
/// `ok`), `error` for a failed handler, the panel epoch and the host-only
/// completion marker.
fn completion_params(
    job_id: &str,
    status: JobStatus,
    result: Value,
    error: Option<String>,
    panel_epoch: u64,
) -> CborMap {
    let mut params = vec![
        ("job_id".to_owned(), Value::Text(job_id.to_owned())),
        ("status".to_owned(), Value::Text(status.as_str().to_owned())),
        ("result".to_owned(), result),
        (PANEL_EPOCH_PARAM.to_owned(), Value::U64(panel_epoch)),
        (HOST_COMPLETION_PARAM.to_owned(), Value::Bool(true)),
    ];
    if let Some(error) = error {
        params.push(("error".to_owned(), Value::Text(error)));
    }
    CborMap(params)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::host_functions::ui::{route_ui_payload, RouteError, RoutePolicy};
    use crate::services::org::DEFAULT_ORG_ID;
    use crate::addon::ui_session::{CompletionMark, UiOutbox};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tentaflow_sdk_spec::protocol::ui::component::{Component, FieldMap};
    use tentaflow_sdk_spec::protocol::ui::panel::PanelShell;
    use tentaflow_sdk_spec::protocol::ui::slot::{
        CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility,
    };
    use tentaflow_sdk_spec::protocol::ui::slot_msg::SlotContent;
    use tentaflow_sdk_spec::{Envelope, UiPayload, Value};

    const ADDON: &str = "rag-test";
    const PANEL: &str = "main";

    type Behavior = dyn Fn(&JobCall) -> anyhow::Result<serde_json::Value> + Send + Sync;

    /// A map of params as JSON, for assertions.
    fn json(params: &CborMap) -> serde_json::Value {
        let map = params
            .0
            .iter()
            .map(|(k, v)| (Value::Text(k.clone()), v.clone()))
            .collect();
        tentaflow_sdk_spec::protocol::value_json::value_to_json(&Value::Map(map)).unwrap()
    }

    #[derive(Debug, Clone)]
    struct Completion {
        addon_id: String,
        tool: String,
        params: serde_json::Value,
        user_id: String,
        stamp: UiCallStamp,
    }

    struct FakeExecutor {
        behavior: Box<Behavior>,
        calls: Mutex<Vec<JobCall>>,
        completions: Mutex<Vec<Completion>>,
        returned: AtomicUsize,
    }

    impl FakeExecutor {
        fn new(
            behavior: impl Fn(&JobCall) -> anyhow::Result<serde_json::Value> + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                behavior: Box::new(behavior),
                calls: Mutex::new(Vec::new()),
                completions: Mutex::new(Vec::new()),
                returned: AtomicUsize::new(0),
            })
        }
    }

    impl JobExecutor for FakeExecutor {
        fn run(&self, call: JobCall) -> anyhow::Result<Value> {
            self.calls.lock().push(call.clone());
            let result = (self.behavior)(&call);
            self.returned.fetch_add(1, Ordering::SeqCst);
            result.map(|v| tentaflow_sdk_spec::protocol::value_json::json_to_value(&v).unwrap())
        }

        fn run_completion(
            &self,
            addon_id: &str,
            tool: &str,
            params: CborMap,
            user_id: &str,
            stamp: UiCallStamp,
        ) -> anyhow::Result<()> {
            self.completions.lock().push(Completion {
                addon_id: addon_id.into(),
                tool: tool.into(),
                params: json(&params),
                user_id: user_id.into(),
                stamp,
            });
            Ok(())
        }
    }

    struct Fixture {
        sessions: Arc<SessionRegistry>,
        lanes: Arc<UiLanes>,
        executor: Arc<FakeExecutor>,
        runner: Arc<JobRunner>,
    }

    fn fixture(executor: Arc<FakeExecutor>, limits: JobLimits) -> Fixture {
        let sessions = Arc::new(SessionRegistry::new());
        let lanes = Arc::new(UiLanes::for_sessions(Arc::clone(&sessions)));
        let runner = JobRunner::new(
            executor.clone(),
            Some(Arc::clone(&sessions)),
            Arc::clone(&lanes),
            limits,
        );
        Fixture {
            sessions,
            lanes,
            executor,
            runner,
        }
    }

    fn empty_comp() -> Component {
        Component {
            tag: 0x0001,
            id: "x".into(),
            fields: FieldMap::default(),
            handlers: None,
            bind: None,
            a11y: None,
            visibility: None,
            test_id: None,
        }
    }

    fn shell(panel_epoch: u64) -> UiPayload {
        UiPayload::PanelShell(PanelShell {
            addon_id: ADDON.into(),
            panel_id: PANEL.into(),
            panel_epoch,
            layout: empty_comp(),
            slots: vec![SlotDecl {
                id: "content".into(),
                semantics: SlotSemantics::MainContent,
                default_state: SlotDefault::Empty,
                cache_policy: CachePolicy::None,
                visibility: SlotVisibility::Always,
                max_payload_bytes: None,
                owner: None,
            }],
            initial_state: vec![],
            initial_commands: vec![],
            ui: None,
            templates: Vec::new(),
            collections: Vec::new(),
            i18n: None,
            shortcuts: Vec::new(),
            palette: None,
            client: None,
            client_unavailable: None,
        })
    }

    fn slot_content(panel_epoch: u64) -> UiPayload {
        UiPayload::SlotContent(SlotContent {
            addon_id: ADDON.into(),
            panel_id: PANEL.into(),
            panel_epoch,
            slot_id: "content".into(),
            fragment: empty_comp(),
            state_overlay: None,
        })
    }

    fn stamp(conn: u64, epoch: u64, intent: u64, kind: UiCallKind) -> UiCallStamp {
        UiCallStamp {
            connection_id: conn,
            org_id: DEFAULT_ORG_ID.into(),
            panel_id: PANEL.into(),
            panel_epoch: epoch,
            intent,
            kind,
            lane: ActionLane::Serial,
            supersede_key: Some(SupersedeKey::Action("delete".into())),
            ticket: LaneTicket::new(),
        }
    }

    /// A connection of `user` with the panel open and its shell rendered.
    fn open_panel(sessions: &SessionRegistry, conn: u64, user: &str) -> (Arc<UiOutbox>, u64) {
        let outbox = sessions.register(conn, user, false, SessionRegistry::test_org());
        let epoch = sessions.open_panel(conn, ADDON, PANEL).unwrap();
        let open = stamp(conn, epoch, 1, UiCallKind::PanelOpen);
        route_ui_payload(
            sessions,
            ADDON,
            Some(user),
            Some(&open),
            CompletionMark::now(),
            open.ticket.call(),
            shell(epoch),
            &RoutePolicy::default(),
        )
        .unwrap();
        outbox.pop_encoded().unwrap();
        (outbox, epoch)
    }

    fn params(entries: &[(&str, Value)]) -> Value {
        Value::Map(
            entries
                .iter()
                .map(|(k, v)| (Value::Text((*k).into()), v.clone()))
                .collect(),
        )
    }

    fn request(user: &str, origin: UiCallStamp, on_complete: Option<&str>) -> JobRequest {
        JobRequest {
            addon_id: ADDON.into(),
            user_id: user.into(),
            name: "delete-collection".into(),
            params: params(&[("collection", Value::Text("c-1".into()))]),
            on_complete: on_complete.map(str::to_owned),
            origin,
        }
    }

    fn drain(outbox: &UiOutbox) -> Vec<Envelope<UiPayload>> {
        std::iter::from_fn(|| outbox.pop_encoded())
            .map(|b| minicbor::decode(&b).unwrap())
            .collect()
    }

    async fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A gate a fake handler blocks on until the test opens it.
    fn gate() -> (
        Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
        impl Fn() + Clone,
    ) {
        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let opener = Arc::clone(&gate);
        let open = move || {
            *opener.0.lock().unwrap() = true;
            opener.1.notify_all();
        };
        (gate, open)
    }

    fn wait_gate(gate: &(std::sync::Mutex<bool>, std::sync::Condvar)) {
        let mut open = gate.0.lock().unwrap();
        while !*open {
            open = gate.1.wait(open).unwrap();
        }
    }

    fn worker_state(
        addon_id: &str,
        db: crate::db::DbPool,
        checker: Arc<crate::addon::permissions::PermissionChecker>,
    ) -> crate::addon::AddonState {
        crate::addon::AddonState {
            addon_id: addon_id.to_string(),
            instance_id: "w".to_string(),
            user_id: None,
            org_id: None,
            db,
            permissions: vec!["storage".to_string()],
            event_bus: Arc::new(crate::addon::event_bus::EventBus::new()),
            permission_checker: checker,
            fuel_consumed: 0,
            is_system_call: false,
            call_provenance: AddonCallProvenance::addon(),
            rate_limiter: None,
            net_manager: Arc::new(Mutex::new(
                crate::addon::host_functions::network::NetworkConnectionManager::new(),
            )),
            settings_cipher: Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32])),
            manifest: Arc::new(crate::addon::AddonManifest::default()),
            memory_limit: crate::addon::DEFAULT_MEMORY_LIMIT_BYTES,
            router: None,
            oauth_refresh_guard: Arc::new(
                crate::addon::oauth_refresh_guard::OAuthRefreshGuard::new(),
            ),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
            #[cfg(any(target_os = "ios", target_os = "android"))]
            store_limits: wasmi::StoreLimitsBuilder::new().build(),
        }
    }

    /// The handler runs as the user whose action started the job: a
    /// permission check inside it decides for that user, whatever user id the
    /// addon put into the params.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_runs_with_the_identity_of_the_user_who_started_it() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        crate::db::repository::upsert_permission(
            &db, ADDON, "user", "alice", "storage", "allow", None,
        )
        .unwrap();
        let checker = Arc::new(crate::addon::permissions::PermissionChecker::new(
            db.clone(),
        ));
        checker.refresh_addon(ADDON);

        let seen: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let executor = FakeExecutor::new(move |call| {
            // What `call_tool_inner` gives the worker for a user call.
            let mut state = worker_state(&call.addon_id, db.clone(), Arc::clone(&checker));
            state.user_id = Some(call.user_id.clone());
            state.is_system_call = false;
            state.call_provenance = call.provenance();
            let granted = crate::addon::host_functions::check_permission(&state, "storage", None);
            record.lock().push((call.user_id.clone(), granted));
            Ok(serde_json::json!({}))
        });
        let f = fixture(executor, JobLimits::default());
        let (_a, epoch_a) = open_panel(&f.sessions, 1, "alice");
        let (_b, epoch_b) = open_panel(&f.sessions, 2, "bob");

        let mut spoofed = request("alice", stamp(1, epoch_a, 10, UiCallKind::ServerCall), None);
        spoofed.params = params(&[("user_id", Value::Text("bob".into()))]);
        let job_a = f.runner.start(spoofed).unwrap();
        f.runner
            .start(request(
                "bob",
                stamp(2, epoch_b, 11, UiCallKind::Action),
                None,
            ))
            .unwrap();
        wait_for("both jobs", || seen.lock().len() == 2).await;

        let mut seen = seen.lock().clone();
        seen.sort();
        assert_eq!(seen, vec![("alice".into(), true), ("bob".into(), false)]);
        let calls = f.executor.calls.lock().clone();
        let call = calls.iter().find(|c| c.job_id == job_a).unwrap();
        assert_eq!(call.tool, "job.delete-collection");
        assert_eq!(json(&call.params)["__job_id"], serde_json::json!(job_a));
        assert_eq!(
            call.provenance().correlation_id.as_deref(),
            Some(job_a.as_str())
        );
    }

    /// A job only starts from a live browser call of the panel owner; a job,
    /// a call of another user or a superseded call cannot start one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_starts_only_from_a_live_panel_call_of_its_user() {
        let f = fixture(
            FakeExecutor::new(|_| Ok(serde_json::Value::Null)),
            JobLimits::default(),
        );
        let (_a, epoch) = open_panel(&f.sessions, 1, "alice");

        let foreign = request("mallory", stamp(1, epoch, 5, UiCallKind::Action), None);
        assert_eq!(f.runner.start(foreign), Err(AbiError::Operation));
        let from_job = request("alice", stamp(1, epoch, 5, UiCallKind::Background), None);
        assert_eq!(f.runner.start(from_job), Err(AbiError::Operation));
        let stale = request(
            "alice",
            stamp(1, epoch + 1_000, 5, UiCallKind::Action),
            None,
        );
        assert_eq!(f.runner.start(stale), Err(AbiError::Operation));
        let superseded = stamp(1, epoch, 5, UiCallKind::Action);
        superseded.ticket.supersede();
        assert_eq!(
            f.runner.start(request("alice", superseded, None)),
            Err(AbiError::Operation)
        );

        let mut bad_name = request("alice", stamp(1, epoch, 5, UiCallKind::Action), None);
        bad_name.name = "__host".into();
        assert_eq!(f.runner.start(bad_name), Err(AbiError::Operation));
        let refused = [
            params(&[("__job_id", Value::Text("job-x".into()))]),
            Value::Array(vec![Value::U64(1)]),
            Value::Map(vec![(Value::U64(1), Value::Null)]),
        ];
        for bad in refused {
            let mut job = request("alice", stamp(1, epoch, 5, UiCallKind::Action), None);
            job.params = bad;
            assert_eq!(f.runner.start(job), Err(AbiError::Operation));
        }
        let mut huge = request("alice", stamp(1, epoch, 5, UiCallKind::Action), None);
        huge.params = params(&[("x", Value::Text("a".repeat(MAX_JOB_PARAMS_BYTES)))]);
        assert_eq!(f.runner.start(huge), Err(AbiError::PayloadTooLarge));
        assert!(f.executor.calls.lock().is_empty());
    }

    /// A job longer than the 2 s UI limit runs to its end while the panel's
    /// lane keeps serving actions; its completion then runs on that lane.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_longer_than_the_ui_limit_completes_while_the_lane_stays_free() {
        let run_for = ui_lanes::UI_HANDLER_BUDGET + Duration::from_millis(300);
        let executor = FakeExecutor::new(move |_| {
            std::thread::sleep(run_for);
            Ok(serde_json::json!({"deleted": 3}))
        });
        let f = fixture(executor, JobLimits::default());
        let (_a, epoch) = open_panel(&f.sessions, 1, "alice");
        let job_id = f
            .runner
            .start(request(
                "alice",
                stamp(1, epoch, 7, UiCallKind::Action),
                Some("deleted"),
            ))
            .unwrap();
        wait_for("job start", || f.executor.calls.lock().len() == 1).await;
        let live = || {
            f.sessions
                .completions()
                .is_live(DEFAULT_ORG_ID, ADDON, "alice", PANEL, "deleted")
        };
        assert!(
            live(),
            "the browser cannot call the completion of a running job"
        );

        let lane_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&lane_ran);
        let submitted = Instant::now();
        f.lanes.submit(
            LaneKey {
                addon_id: ADDON.into(),
                user_id: "alice".into(),
                panel_id: PANEL.into(),
            },
            LaneJob {
                connection_id: 1,
                supersede_key: Some(SupersedeKey::Action("refresh".into())),
                lane: ActionLane::Serial,
                host_only: false,
                ticket: LaneTicket::new(),
                run: Box::new(move || flag.store(true, Ordering::SeqCst)),
                reject: Box::new(|why| panic!("lane refused the action: {why:?}")),
            },
        );
        wait_for("lane action", || lane_ran.load(Ordering::SeqCst)).await;
        assert!(
            submitted.elapsed() < Duration::from_millis(500),
            "the lane waited for the job"
        );
        assert_eq!(
            f.executor.returned.load(Ordering::SeqCst),
            0,
            "job still running"
        );

        wait_for("completion", || !f.executor.completions.lock().is_empty()).await;
        let done = f.executor.completions.lock()[0].clone();
        assert_eq!(done.addon_id, ADDON);
        assert_eq!(done.user_id, "alice");
        assert_eq!(done.tool, "ui.main.deleted");
        assert_eq!(done.params["job_id"], serde_json::json!(job_id));
        assert_eq!(done.params["status"], "ok");
        assert_eq!(done.params["result"], serde_json::json!({"deleted": 3}));
        assert_eq!(done.params["__panel_epoch"], serde_json::json!(epoch));
        assert_eq!(done.params["__host_completion"], serde_json::json!(true));
        assert_eq!(done.stamp.kind, UiCallKind::StreamCompletion);
        assert_eq!(done.stamp.connection_id, 1);
        assert!(done.stamp.intent >= 7);
        wait_for("completion id released", || !live()).await;
    }

    /// A cancelled running job completes once with `cancelled` and no result,
    /// even when its handler returned one, and its completion id stops being
    /// host-only once that completion has run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_running_job_completes_once_as_cancelled() {
        let (held, open_gate) = gate();
        let executor = FakeExecutor::new(move |call| {
            wait_gate(&held);
            assert!(call.interrupt.is_raised(), "cancel raised the interrupt");
            Ok(serde_json::json!({"deleted": 3}))
        });
        let f = fixture(executor, JobLimits::default());
        let (_a, epoch) = open_panel(&f.sessions, 1, "alice");
        let job_id = f
            .runner
            .start(request(
                "alice",
                stamp(1, epoch, 7, UiCallKind::Action),
                Some("deleted"),
            ))
            .unwrap();
        let live = || {
            f.sessions
                .completions()
                .is_live(DEFAULT_ORG_ID, ADDON, "alice", PANEL, "deleted")
        };
        wait_for("job start", || f.executor.calls.lock().len() == 1).await;
        assert!(live());
        assert_eq!(f.runner.cancel(DEFAULT_ORG_ID, ADDON, "alice", &job_id), AbiError::Ok);
        open_gate();
        wait_for("completion id released", || !live()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let completions = f.executor.completions.lock().clone();
        assert_eq!(completions.len(), 1, "the completion runs exactly once");
        assert_eq!(completions[0].tool, "ui.main.deleted");
        assert_eq!(completions[0].params["job_id"], serde_json::json!(job_id));
        assert_eq!(completions[0].params["status"], "cancelled");
        assert_eq!(completions[0].params["result"], serde_json::Value::Null);
        assert!(f.runner.table.lock().entries.is_empty());
    }

    /// Per-user and per-addon caps on running and queued jobs; a queued job
    /// starts when a running one ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn running_and_queued_caps_are_enforced() {
        let (held, open_gate) = gate();
        let executor = FakeExecutor::new(move |_| {
            wait_gate(&held);
            Ok(serde_json::Value::Null)
        });
        let limits = JobLimits {
            running_per_user: 1,
            running_per_addon: 2,
            queued_per_user: 1,
            queued_per_addon: 2,
            ..JobLimits::default()
        };
        let f = fixture(executor, limits);
        let (_a, ea) = open_panel(&f.sessions, 1, "alice");
        let (_b, eb) = open_panel(&f.sessions, 2, "bob");
        let (_c, ec) = open_panel(&f.sessions, 3, "carol");
        let alice = || request("alice", stamp(1, ea, 3, UiCallKind::Action), None);

        f.runner.start(alice()).unwrap(); // running
        f.runner.start(alice()).unwrap(); // queued
        assert_eq!(
            f.runner.start(alice()),
            Err(AbiError::QuotaExceeded),
            "per-user cap"
        );
        f.runner
            .start(request("bob", stamp(2, eb, 3, UiCallKind::Action), None))
            .unwrap(); // running: addon now at 2
        f.runner
            .start(request("carol", stamp(3, ec, 3, UiCallKind::Action), None))
            .unwrap(); // queued: addon queue now at 2
        let (_d, ed) = open_panel(&f.sessions, 4, "dave");
        let dave = request("dave", stamp(4, ed, 3, UiCallKind::Action), None);
        assert_eq!(
            f.runner.start(dave),
            Err(AbiError::QuotaExceeded),
            "per-addon cap"
        );
        wait_for("two running", || f.executor.calls.lock().len() == 2).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            f.executor.calls.lock().len(),
            2,
            "queued jobs wait for a slot"
        );

        open_gate();
        wait_for("all four", || {
            f.executor.returned.load(Ordering::SeqCst) == 4
        })
        .await;
        let users: Vec<String> = f
            .executor
            .calls
            .lock()
            .iter()
            .map(|c| c.user_id.clone())
            .collect();
        assert_eq!(users.iter().filter(|u| *u == "alice").count(), 2);
        assert!(users.contains(&"carol".to_string()));
    }

    /// Only the same user of the same addon cancels a job; others get
    /// NotFound. A cancelled running job's handler sees `Cancelled` and its
    /// completion reports `cancelled`; a cancelled queued job never runs and
    /// runs no completion.
    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_by_another_user_or_addon_is_refused() {
        let (held, open_gate) = gate();
        let states: Arc<Mutex<Vec<Option<JobState>>>> = Arc::new(Mutex::new(Vec::new()));
        let runner_slot: Arc<OnceLock<Weak<JobRunner>>> = Arc::new(OnceLock::new());
        let (record, slot) = (Arc::clone(&states), Arc::clone(&runner_slot));
        let executor = FakeExecutor::new(move |call| {
            wait_gate(&held);
            let runner = slot.get().and_then(Weak::upgrade).unwrap();
            record.lock().push(runner.state_of_call(
                &call.addon_id,
                Some(&call.user_id),
                &call.provenance(),
            ));
            Ok(serde_json::Value::Null)
        });
        let f = fixture(executor, JobLimits::default());
        runner_slot.set(Arc::downgrade(&f.runner)).unwrap();
        let (_a, epoch) = open_panel(&f.sessions, 1, "alice");
        let running = f
            .runner
            .start(request(
                "alice",
                stamp(1, epoch, 3, UiCallKind::Action),
                Some("done"),
            ))
            .unwrap();
        let queued = f
            .runner
            .start(request(
                "alice",
                stamp(1, epoch, 3, UiCallKind::Action),
                Some("done"),
            ))
            .unwrap();
        wait_for("job start", || f.executor.calls.lock().len() == 1).await;

        let foreign = f.runner.cancel("other-org", ADDON, "alice", &running);
        if foreign != AbiError::NotFound {
            open_gate();
        }
        assert_eq!(foreign, AbiError::NotFound);
        assert_eq!(f.runner.cancel(DEFAULT_ORG_ID, ADDON, "bob", &running), AbiError::NotFound);
        assert_eq!(
            f.runner.cancel(DEFAULT_ORG_ID, "other-addon", "alice", &running),
            AbiError::NotFound
        );
        assert_eq!(
            f.runner.cancel(DEFAULT_ORG_ID, ADDON, "alice", "job-unknown"),
            AbiError::NotFound
        );

        assert_eq!(f.runner.cancel(DEFAULT_ORG_ID, ADDON, "alice", &queued), AbiError::Ok);
        assert_eq!(f.runner.cancel(DEFAULT_ORG_ID, ADDON, "alice", &running), AbiError::Ok);
        assert_eq!(
            f.runner.cancel(DEFAULT_ORG_ID, ADDON, "alice", &running),
            AbiError::NotFound,
            "already cancelled"
        );
        open_gate();
        wait_for("handler return", || {
            f.executor.returned.load(Ordering::SeqCst) == 1
        })
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(
            f.executor.calls.lock().len(),
            1,
            "the cancelled queued job never ran"
        );
        assert_eq!(*states.lock(), vec![Some(JobState::Cancelled)]);
        let completions = f.executor.completions.lock().clone();
        assert_eq!(
            completions.len(),
            1,
            "only the running job completes, the queued one does not"
        );
        assert_eq!(completions[0].params["job_id"], serde_json::json!(running));
        assert_eq!(completions[0].params["status"], "cancelled");
        assert!(f.runner.table.lock().entries.is_empty());
    }

    /// The job's UI messages reach the panel instance that started it and
    /// nothing else: not the user's other tab, not another user's tab.
    #[tokio::test(flavor = "multi_thread")]
    async fn ui_output_reaches_only_the_starting_panel_connection() {
        let routed: Arc<Mutex<Vec<Result<usize, RouteError>>>> = Arc::new(Mutex::new(Vec::new()));
        let sessions_slot: Arc<OnceLock<Arc<SessionRegistry>>> = Arc::new(OnceLock::new());
        let (record, slot) = (Arc::clone(&routed), Arc::clone(&sessions_slot));
        let executor = FakeExecutor::new(move |call| {
            let sessions = slot.get().unwrap();
            let provenance = call.provenance();
            let result = route_ui_payload(
                sessions,
                &call.addon_id,
                Some(&call.user_id),
                provenance.ui.as_ref(),
                provenance.started_at,
                provenance.call,
                slot_content(call.stamp.panel_epoch),
                &RoutePolicy::default(),
            );
            record.lock().push(result);
            Ok(serde_json::Value::Null)
        });
        let f = fixture(executor, JobLimits::default());
        assert!(sessions_slot.set(Arc::clone(&f.sessions)).is_ok());
        let (tab_a, epoch_a) = open_panel(&f.sessions, 1, "alice");
        let (tab_b, _) = open_panel(&f.sessions, 2, "alice");
        let (other, _) = open_panel(&f.sessions, 3, "bob");
        f.sessions.get(1).unwrap().lock().complete_intent(20);

        f.runner
            .start(request(
                "alice",
                stamp(1, epoch_a, 9, UiCallKind::Action),
                None,
            ))
            .unwrap();
        wait_for("job", || !routed.lock().is_empty()).await;

        assert_eq!(routed.lock()[0], Ok(1));
        let got = drain(&tab_a);
        assert_eq!(got.len(), 1);
        // No request answered; based on the last intent completed at start.
        assert_eq!((got[0].correlation_id, got[0].basis_seq), (None, Some(20)));
        assert!(drain(&tab_b).is_empty());
        assert!(drain(&other).is_empty());
    }

    /// Closing the panel does not stop the job: it runs to its end, its UI
    /// messages are refused and its completion is not run.
    #[tokio::test(flavor = "multi_thread")]
    async fn panel_close_leaves_the_job_running_and_drops_its_ui_output() {
        let (held, open_gate) = gate();
        let routed: Arc<Mutex<Vec<Result<usize, RouteError>>>> = Arc::new(Mutex::new(Vec::new()));
        let sessions_slot: Arc<OnceLock<Arc<SessionRegistry>>> = Arc::new(OnceLock::new());
        let (record, slot) = (Arc::clone(&routed), Arc::clone(&sessions_slot));
        let executor = FakeExecutor::new(move |call| {
            wait_gate(&held);
            let provenance = call.provenance();
            let result = route_ui_payload(
                slot.get().unwrap(),
                &call.addon_id,
                Some(&call.user_id),
                provenance.ui.as_ref(),
                provenance.started_at,
                provenance.call,
                slot_content(call.stamp.panel_epoch),
                &RoutePolicy::default(),
            );
            record.lock().push(result);
            Ok(serde_json::json!({"deleted": 1}))
        });
        let f = fixture(executor, JobLimits::default());
        assert!(sessions_slot.set(Arc::clone(&f.sessions)).is_ok());
        let (tab, epoch) = open_panel(&f.sessions, 1, "alice");
        f.runner
            .start(request(
                "alice",
                stamp(1, epoch, 4, UiCallKind::Action),
                Some("deleted"),
            ))
            .unwrap();
        wait_for("job start", || f.executor.calls.lock().len() == 1).await;

        assert!(f.sessions.close_panel(1, ADDON, PANEL, epoch));
        // The same tab reopens the panel: a new instance the job never saw.
        f.sessions.open_panel(1, ADDON, PANEL).unwrap();
        open_gate();
        wait_for("job end", || {
            f.executor.returned.load(Ordering::SeqCst) == 1
        })
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert!(matches!(routed.lock()[0], Err(RouteError::Rejected(_))));
        assert!(drain(&tab).is_empty());
        assert!(f.executor.completions.lock().is_empty());
        assert!(f.runner.table.lock().entries.is_empty());
    }

    /// Past its deadline a job's UI is refused, its handler sees `TimedOut`,
    /// and its completion reports `timed_out` without a result.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_past_its_deadline_ends_timed_out() {
        let states: Arc<Mutex<Vec<(Option<JobState>, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let runner_slot: Arc<OnceLock<Weak<JobRunner>>> = Arc::new(OnceLock::new());
        let (record, slot) = (Arc::clone(&states), Arc::clone(&runner_slot));
        let executor = FakeExecutor::new(move |call| {
            std::thread::sleep(Duration::from_millis(400));
            let runner = slot.get().and_then(Weak::upgrade).unwrap();
            record.lock().push((
                runner.state_of_call(&call.addon_id, Some(&call.user_id), &call.provenance()),
                call.stamp.ticket.is_superseded(),
            ));
            Ok(serde_json::json!({"late": true}))
        });
        let limits = JobLimits {
            deadline: Duration::from_millis(100),
            ..JobLimits::default()
        };
        let f = fixture(executor, limits);
        runner_slot.set(Arc::downgrade(&f.runner)).unwrap();
        let (_tab, epoch) = open_panel(&f.sessions, 1, "alice");
        f.runner
            .start(request(
                "alice",
                stamp(1, epoch, 4, UiCallKind::Action),
                Some("done"),
            ))
            .unwrap();
        wait_for("completion", || !f.executor.completions.lock().is_empty()).await;

        assert_eq!(*states.lock(), vec![(Some(JobState::TimedOut), true)]);
        let done = f.executor.completions.lock()[0].clone();
        assert_eq!(done.params["status"], "timed_out");
        assert_eq!(done.params["result"], serde_json::Value::Null);
    }

    // -------------------------------------------------------------------------
    // Jobs in a real addon manager (desktop: wasmtime epoch interruption)
    // -------------------------------------------------------------------------

    /// How a job handler returned in a real addon manager.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Returned {
        Ok,
        Interrupted,
        DeadlineExceeded,
        Failed(String),
    }

    /// Runs job handlers in a real `AddonManager` (the slow test addon of
    /// `deadline_fixture`, installed as [`ADDON`]) and records completions
    /// only: that addon declares no panel action to run them in.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    struct ManagerJobs {
        manager: Arc<AddonManager>,
        returned: Mutex<Vec<(Instant, Returned)>>,
        completions: Mutex<Vec<serde_json::Value>>,
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    impl JobExecutor for ManagerJobs {
        fn run(&self, call: JobCall) -> anyhow::Result<Value> {
            let result = self.manager.call_job(call);
            let returned = match &result {
                Ok(_) => Returned::Ok,
                Err(e) if e.downcast_ref::<crate::addon::CallInterrupted>().is_some() => {
                    Returned::Interrupted
                }
                Err(e) if e.downcast_ref::<CallDeadlineExceeded>().is_some() => {
                    Returned::DeadlineExceeded
                }
                Err(e) => Returned::Failed(format!("{e:#}")),
            };
            self.returned.lock().push((Instant::now(), returned));
            result
        }

        fn run_completion(
            &self,
            _addon_id: &str,
            _tool: &str,
            params: CborMap,
            _user_id: &str,
            _stamp: UiCallStamp,
        ) -> anyhow::Result<()> {
            self.completions.lock().push(json(&params));
            Ok(())
        }
    }

    /// A real manager with the slow addon and ONE pooled worker (its id is
    /// returned), a runner over it and alice's panel open.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn manager_fixture(
        limits: JobLimits,
    ) -> (
        Arc<ManagerJobs>,
        Arc<JobRunner>,
        Arc<SessionRegistry>,
        String,
    ) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: crate::db::DbPool = Arc::new(crate::db::Db::from_connection(conn));
        crate::addon::deadline_fixture::install_ui(&db, ADDON);
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let manager = Arc::new(AddonManager::new(db, cipher).expect("addon manager"));
        let worker = manager.start_addon(ADDON, None, None).expect("worker");
        let jobs = Arc::new(ManagerJobs {
            manager,
            returned: Mutex::new(Vec::new()),
            completions: Mutex::new(Vec::new()),
        });
        let sessions = Arc::new(SessionRegistry::new());
        let lanes = Arc::new(UiLanes::for_sessions(Arc::clone(&sessions)));
        let runner = JobRunner::new(jobs.clone(), Some(Arc::clone(&sessions)), lanes, limits);
        (jobs, runner, sessions, worker)
    }

    /// A job whose handler spins in guest code for 3 s (`Z` in its name).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn spinning_job(epoch: u64) -> JobRequest {
        let mut job = request(
            "alice",
            stamp(1, epoch, 7, UiCallKind::Action),
            Some("done"),
        );
        job.name = "spinZ".into();
        job
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn on_runtime(test: impl std::future::Future<Output = ()>) {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(test)
        });
    }

    /// Cancel cuts a running job's busy guest off within about one epoch
    /// tick, the job completes once as `cancelled`, and the trapped worker is
    /// never pooled again: a replacement takes its place.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn cancel_cuts_off_a_running_job_and_discards_its_worker() {
        on_runtime(async {
            let (jobs, runner, sessions, worker) = manager_fixture(JobLimits::default());
            let (_tab, epoch) = open_panel(&sessions, 1, "alice");
            let pooled = || crate::addon::deadline_fixture::pooled(&jobs.manager, ADDON);
            let job_id = runner.start(spinning_job(epoch)).unwrap();
            wait_for("the job takes the worker", || pooled().is_empty()).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(jobs.returned.lock().is_empty(), "the handler still spins");

            let cancelled_at = Instant::now();
            assert_eq!(runner.cancel(DEFAULT_ORG_ID, ADDON, "alice", &job_id), AbiError::Ok);
            wait_for("the handler returns", || !jobs.returned.lock().is_empty()).await;
            let (returned_at, returned) = jobs.returned.lock()[0].clone();
            assert_eq!(returned, Returned::Interrupted);
            let took = returned_at.saturating_duration_since(cancelled_at);
            assert!(
                took < Duration::from_millis(250),
                "cut off {took:?} after the cancel"
            );

            wait_for("completion", || !jobs.completions.lock().is_empty()).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let completions = jobs.completions.lock().clone();
            assert_eq!(completions.len(), 1, "the completion runs exactly once");
            assert_eq!(completions[0]["job_id"], serde_json::json!(job_id));
            assert_eq!(completions[0]["status"], "cancelled");
            assert_eq!(completions[0]["result"], serde_json::Value::Null);

            let after = pooled();
            assert_eq!(after.len(), 1, "a replacement worker is pooled");
            assert_ne!(after[0], worker, "the trapped worker is not reused");
            assert!(runner.table.lock().entries.is_empty());
        });
    }

    /// A job still running at its deadline is cut off by the same epoch
    /// mechanism: it completes as `timed_out` and its worker is replaced.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_running_job_is_cut_off_at_its_deadline() {
        on_runtime(async {
            let limits = JobLimits {
                deadline: Duration::from_millis(300),
                ..JobLimits::default()
            };
            let (jobs, runner, sessions, worker) = manager_fixture(limits);
            let (_tab, epoch) = open_panel(&sessions, 1, "alice");
            let started = Instant::now();
            runner.start(spinning_job(epoch)).unwrap();

            wait_for("the handler returns", || !jobs.returned.lock().is_empty()).await;
            let (returned_at, returned) = jobs.returned.lock()[0].clone();
            assert_eq!(returned, Returned::DeadlineExceeded);
            let took = returned_at.saturating_duration_since(started);
            assert!(
                took >= Duration::from_millis(290) && took < Duration::from_millis(1000),
                "cut off after {took:?}"
            );

            wait_for("completion", || !jobs.completions.lock().is_empty()).await;
            let completions = jobs.completions.lock().clone();
            assert_eq!(completions.len(), 1);
            assert_eq!(completions[0]["status"], "timed_out");
            let after = crate::addon::deadline_fixture::pooled(&jobs.manager, ADDON);
            assert_eq!(after.len(), 1, "a replacement worker is pooled");
            assert_ne!(after[0], worker, "the trapped worker is not reused");
        });
    }

    #[test]
    fn a_failed_handler_reports_its_error_to_the_completion() {
        let params = completion_params(
            "job-1",
            JobStatus::Error,
            Value::Null,
            Some("boom".into()),
            5,
        );
        assert_eq!(
            json(&params),
            serde_json::json!({
                "job_id": "job-1",
                "status": "error",
                "result": null,
                "error": "boom",
                "__panel_epoch": 5,
                "__host_completion": true,
            })
        );
    }
}
