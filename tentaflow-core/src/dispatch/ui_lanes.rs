// =============================================================================
// File: dispatch/ui_lanes.rs
// Execution lanes for addon UI work. Every (addon, user, panel) gets one
// bounded FIFO lane served by one worker at a time, so the calls of a panel run
// in the order the browser sent them, while panels of other addons and users
// never wait for each other. `latest` / `stream` actions supersede their own
// earlier, still unanswered calls instead of queueing behind them; an admitted
// `stream` call also ends the panel streams its earlier calls bound. Host-only
// jobs (stream completions) have their own room in a lane, so a lane full of
// browser calls never drops one. A browser job waits in its lane at most
// LANE_QUEUE_WAIT_MAX: one expiry task takes overdue jobs out and refuses
// them, so a reply never waits for a long call ahead of it. The lane deadline
// of an action is here too.
// Example:
//   ui_lanes::global().submit(key, job);  // job.run runs on a blocking thread
// =============================================================================

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;

use crate::addon::ui_session::{LaneTicket, SupersedeKey, SessionRegistry};

/// Jobs one lane may hold waiting behind the running one. A browser that
/// clicks faster than the addon answers is told to back off instead of
/// building a queue whose answers would arrive long after they matter.
pub const LANE_CAPACITY: usize = 16;

/// Lanes one connection may have work in at once. Lanes are keyed by panel,
/// and panels per connection are capped too; this keeps a page that closes
/// and opens panels faster than their jobs finish from growing the table.
pub const MAX_LANES_PER_CONNECTION: usize = 32;

/// Host-only jobs (stream completions) one lane may hold waiting, counted
/// apart from [`LANE_CAPACITY`]: browser calls can fill their share, never
/// this one.
pub const HOST_JOB_CAPACITY: usize = 16;

/// How long a browser job may wait in its lane before it starts. Past it the
/// job is refused ([`Rejection::Expired`]) and never runs; host jobs have no
/// such deadline.
pub const LANE_QUEUE_WAIT_MAX: Duration = Duration::from_secs(10);

/// How long the expiry task idles with nothing queued before it checks
/// whether its lanes still exist.
const EXPIRY_IDLE_CHECK: Duration = Duration::from_secs(30);

/// Time a UI handler may take. Every handler run over it is counted and
/// logged; an action on the `serial` / `latest` lane is also cut off at it
/// (desktop, see [`action_deadline`]).
pub const UI_HANDLER_BUDGET: Duration = Duration::from_secs(2);

/// Deadline of an action on the `stream` lane: long work the browser asked
/// for explicitly, still bounded so a stuck handler frees its worker.
pub const STREAM_ACTION_DEADLINE: Duration = Duration::from_secs(120);

/// How long an action on `lane` may run before its guest is cut off.
pub fn action_deadline(lane: ActionLane) -> Duration {
    match lane {
        ActionLane::Serial | ActionLane::Latest => UI_HANDLER_BUDGET,
        ActionLane::Stream => STREAM_ACTION_DEADLINE,
    }
}

/// UI handler runs that took longer than [`UI_HANDLER_BUDGET`].
static OVER_BUDGET_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Lane identity: the panel of one addon as seen by one user. All of the
/// user's tabs share it, so two tabs cannot run the same panel's handlers
/// concurrently against shared per-user state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LaneKey {
    pub addon_id: String,
    pub user_id: String,
    pub panel_id: String,
}

/// Why a job was never run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// A newer call of the same action from the same connection replaced it.
    Superseded,
    /// The lane was full.
    RateLimited,
    /// No async runtime to run the worker on.
    Unavailable,
    /// It waited longer than [`LANE_QUEUE_WAIT_MAX`] to start.
    Expired,
}

/// One unit of UI work for a lane.
pub struct LaneJob {
    pub connection_id: u64,
    /// Only calls of the same kind and name can replace one another.
    pub supersede_key: Option<SupersedeKey>,
    pub lane: ActionLane,
    /// Work Core queued itself (a stream completion), which no browser can
    /// send: it is admitted against [`HOST_JOB_CAPACITY`] and the
    /// connection's lane cap does not apply to it.
    pub host_only: bool,
    pub ticket: Arc<LaneTicket>,
    /// The work itself; runs on a blocking thread (it calls into WASM).
    pub run: Box<dyn FnOnce() + Send>,
    /// Tells the browser the job will not run. Called without any lane lock.
    pub reject: Box<dyn FnOnce(Rejection) + Send>,
}

/// A job waiting in a lane, with the time it must start by (`None` for host
/// jobs).
struct Queued {
    job: LaneJob,
    deadline: Option<Instant>,
}

impl std::ops::Deref for Queued {
    type Target = LaneJob;

    fn deref(&self) -> &LaneJob {
        &self.job
    }
}

struct Running {
    connection_id: u64,
    supersede_key: Option<SupersedeKey>,
    ticket: Arc<LaneTicket>,
}

#[derive(Default)]
struct Lane {
    queue: VecDeque<Queued>,
    running: Option<Running>,
}

impl Lane {
    /// Whether the connection has a job running or waiting here.
    fn serves(&self, connection_id: u64) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.connection_id == connection_id)
            || self.queue.iter().any(|j| j.connection_id == connection_id)
    }
}

/// All lanes of the process.
pub struct UiLanes {
    lanes: Mutex<HashMap<LaneKey, Lane>>,
    capacity: usize,
    /// Sessions whose bound streams an admitted `stream` call supersedes;
    /// `None` = the process-wide registry.
    sessions: Option<Arc<SessionRegistry>>,
    /// [`LANE_QUEUE_WAIT_MAX`]; shorter in tests.
    queue_wait: Duration,
    /// Start deadlines of queued browser jobs; the expiry task sleeps until
    /// the earliest. Entries of jobs that left earlier stay until due.
    deadlines: Mutex<BinaryHeap<Reverse<Instant>>>,
    expiry_wake: Arc<tokio::sync::Notify>,
    expiry_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Default for UiLanes {
    fn default() -> Self {
        Self::with_capacity(LANE_CAPACITY)
    }
}

impl UiLanes {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            lanes: Mutex::new(HashMap::new()),
            capacity,
            sessions: None,
            queue_wait: LANE_QUEUE_WAIT_MAX,
            deadlines: Mutex::new(BinaryHeap::new()),
            expiry_wake: Arc::new(tokio::sync::Notify::new()),
            expiry_task: Mutex::new(None),
        }
    }

    /// Lanes serving the connections of `sessions` instead of the
    /// process-wide registry.
    pub fn for_sessions(sessions: Arc<SessionRegistry>) -> Self {
        Self {
            sessions: Some(sessions),
            ..Self::default()
        }
    }

    fn sessions(&self) -> Option<&Arc<SessionRegistry>> {
        match &self.sessions {
            Some(sessions) => Some(sessions),
            None => crate::addon::ui_session::global_registry(),
        }
    }

    /// A full lane rejects immediately. At [`MAX_LANES_PER_CONNECTION`], a
    /// browser job may only use a lane already serving its connection, even
    /// when another tab has work on the requested lane. Host jobs are exempt
    /// from this connection cap. An admitted `latest` / `stream` job drops queued
    /// jobs with the same key from the same connection and marks the running
    /// one superseded; a job that is not admitted supersedes nothing, so its
    /// predecessors still run.
    pub fn submit(self: &Arc<Self>, key: LaneKey, job: LaneJob) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::error!(addon = %key.addon_id, "ui lane: no async runtime");
            job.ticket.supersede();
            (job.reject)(Rejection::Unavailable);
            return;
        };

        let mut rejected: Vec<(LaneJob, Rejection)> = Vec::new();
        // A `latest` / `stream` call that will run takes over from the
        // streams earlier calls of its action left running after they
        // returned; a `serial` call keeps them (live captions keep every call).
        let mut supersedes_streams: Option<(u64, SupersedeKey)> = None;
        let mut queued_deadline = None;
        let spawn_worker = {
            let mut lanes = self.lanes.lock();
            let fresh = !lanes.contains_key(&key);
            let lanes_full = !lanes.get(&key).is_some_and(|lane| lane.serves(job.connection_id))
                && !job.host_only
                && lanes
                    .values()
                    .filter(|lane| lane.serves(job.connection_id))
                    .count()
                    >= MAX_LANES_PER_CONNECTION;
            let lane = lanes.entry(key.clone()).or_default();

            // The same action of the same connection, which a `latest` /
            // `stream` job replaces.
            let supersedes = matches!(job.lane, ActionLane::Latest | ActionLane::Stream)
                .then_some(job.supersede_key.as_ref())
                .flatten()
                .map(|action_id| {
                    let connection_id = job.connection_id;
                    move |other_connection: u64, other_action: Option<&SupersedeKey>| {
                        other_connection == connection_id && other_action == Some(action_id)
                    }
                });
            let replaced = supersedes.as_ref().map_or(0, |same| {
                lane.queue
                    .iter()
                    .filter(|q| !q.host_only && same(q.connection_id, q.supersede_key.as_ref()))
                    .count()
            });

            // Browser and host jobs are admitted against separate budgets.
            let (waiting, capacity) = if job.host_only {
                (
                    lane.queue.iter().filter(|q| q.host_only).count(),
                    HOST_JOB_CAPACITY,
                )
            } else {
                (
                    lane.queue.iter().filter(|q| !q.host_only).count() - replaced,
                    self.capacity,
                )
            };
            if lanes_full || waiting >= capacity {
                rejected.push((job, Rejection::RateLimited));
            } else {
                if let Some(same) = &supersedes {
                    let mut kept = VecDeque::with_capacity(lane.queue.len());
                    for queued in lane.queue.drain(..) {
                        if !queued.host_only
                            && same(queued.connection_id, queued.supersede_key.as_ref())
                        {
                            rejected.push((queued.job, Rejection::Superseded));
                        } else {
                            kept.push_back(queued);
                        }
                    }
                    lane.queue = kept;
                    if let Some(running) = &lane.running {
                        if same(running.connection_id, running.supersede_key.as_ref()) {
                            running.ticket.supersede();
                        }
                    }
                }
                if supersedes.is_some() {
                    supersedes_streams = job
                        .supersede_key
                        .clone()
                        .map(|action_id| (job.connection_id, action_id));
                }
                let deadline = (!job.host_only).then(|| Instant::now() + self.queue_wait);
                queued_deadline = deadline;
                lane.queue.push_back(Queued { job, deadline });
            }
            // A lane is in the map exactly while its worker lives: the worker
            // removes it under this lock when it finds the queue empty.
            let spawn = fresh && !lane.queue.is_empty();
            if fresh && lane.queue.is_empty() {
                lanes.remove(&key);
            }
            spawn
        };

        for (job, why) in rejected {
            job.ticket.supersede();
            (job.reject)(why);
        }

        if let (Some((connection_id, action_id)), Some(sessions)) =
            (supersedes_streams, self.sessions())
        {
            sessions
                .streams()
                .end_action(connection_id, &key.addon_id, &key.panel_id, &action_id);
        }

        if let Some(deadline) = queued_deadline {
            self.deadlines.lock().push(Reverse(deadline));
            self.ensure_expiry(&runtime);
            self.expiry_wake.notify_one();
        }

        if spawn_worker {
            let lanes = Arc::clone(self);
            runtime.spawn(async move { lanes.work(key).await });
        }
    }

    /// Starts the expiry task on `runtime` unless one runs.
    fn ensure_expiry(self: &Arc<Self>, runtime: &tokio::runtime::Handle) {
        let mut task = self.expiry_task.lock();
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let lanes = Arc::downgrade(self);
        let wake = Arc::clone(&self.expiry_wake);
        *task = Some(runtime.spawn(expire_loop(lanes, wake)));
    }

    /// Takes every queued browser job past its start deadline out of its
    /// lane and refuses it, after the lane lock is released (`reject` queues
    /// into the outbox and closes panels). Returns the next deadline.
    fn expire_due(&self, now: Instant) -> Option<Instant> {
        let expired: Vec<LaneJob> = {
            let mut lanes = self.lanes.lock();
            let mut expired = Vec::new();
            for lane in lanes.values_mut() {
                if !lane.queue.iter().any(|q| q.deadline.is_some_and(|d| d <= now)) {
                    continue;
                }
                let mut kept = VecDeque::with_capacity(lane.queue.len());
                for queued in lane.queue.drain(..) {
                    if queued.deadline.is_some_and(|d| d <= now) {
                        expired.push(queued.job);
                    } else {
                        kept.push_back(queued);
                    }
                }
                lane.queue = kept;
            }
            expired
        };
        let next = {
            let mut deadlines = self.deadlines.lock();
            while deadlines.peek().is_some_and(|Reverse(d)| *d <= now) {
                deadlines.pop();
            }
            deadlines.peek().map(|Reverse(d)| *d)
        };
        for job in expired {
            job.ticket.supersede();
            (job.reject)(Rejection::Expired);
        }
        next
    }

    /// Serves one lane until it is empty, then removes it.
    async fn work(self: Arc<Self>, key: LaneKey) {
        loop {
            // A job past its start deadline that the expiry task has not
            // reached yet is refused here instead of started.
            let mut expired = Vec::new();
            let next = {
                let mut lanes = self.lanes.lock();
                let Some(lane) = lanes.get_mut(&key) else {
                    return;
                };
                lane.running = None;
                let now = Instant::now();
                loop {
                    match lane.queue.pop_front() {
                        Some(queued) if queued.deadline.is_some_and(|d| d <= now) => {
                            expired.push(queued.job);
                        }
                        Some(Queued { job, .. }) => {
                            lane.running = Some(Running {
                                connection_id: job.connection_id,
                                supersede_key: if job.host_only { None } else { job.supersede_key.clone() },
                                ticket: Arc::clone(&job.ticket),
                            });
                            break Some(job);
                        }
                        None => {
                            lanes.remove(&key);
                            break None;
                        }
                    }
                }
            };
            for job in expired {
                job.ticket.supersede();
                (job.reject)(Rejection::Expired);
            }
            let Some(job) = next else {
                return;
            };
            if let Err(e) = tokio::task::spawn_blocking(job.run).await {
                tracing::error!(addon = %key.addon_id, error = %e, "ui lane job panicked");
            }
        }
    }

    pub(super) fn cancel_read(&self, key: &LaneKey, connection_id: u64, epoch: u64, intent: u64) {
        let matches = |id, ticket: &LaneTicket| {
            id == connection_id
                && ticket
                    .read
                    .get()
                    .is_some_and(|read| read.epoch == epoch && read.intent == intent)
        };
        let job = {
            let mut lanes = self.lanes.lock();
            let Some(lane) = lanes.get_mut(key) else {
                return;
            };
            if let Some(running) = &lane.running {
                if matches(running.connection_id, &running.ticket) {
                    running.ticket.supersede();
                    return;
                }
            }
            lane.queue
                .iter()
                .position(|q| matches(q.connection_id, &q.ticket))
                .and_then(|i| lane.queue.remove(i))
        };
        // Finish the original intent exactly once, outside the lane lock.
        if let Some(Queued { job, .. }) = job {
            job.ticket.supersede();
            (job.reject)(Rejection::Superseded);
        }
    }

    /// Forgets a closed connection: its queued jobs are dropped without an
    /// answer (nobody is listening) and its running job is told to stop.
    pub fn drop_connection(&self, connection_id: u64) {
        let dropped: Vec<LaneJob> = {
            let mut lanes = self.lanes.lock();
            let mut dropped = Vec::new();
            for lane in lanes.values_mut() {
                let mut kept = VecDeque::with_capacity(lane.queue.len());
                for queued in lane.queue.drain(..) {
                    if queued.connection_id == connection_id {
                        dropped.push(queued.job);
                    } else {
                        kept.push_back(queued);
                    }
                }
                lane.queue = kept;
                if let Some(running) = &lane.running {
                    if running.connection_id == connection_id {
                        running.ticket.supersede();
                    }
                }
            }
            dropped
        };
        // Closures are dropped outside the lock: they own handles whose drop
        // may take other locks.
        for job in dropped {
            job.ticket.supersede();
        }
    }

    /// Jobs waiting in a lane (not counting the running one).
    pub fn queued(&self, key: &LaneKey) -> usize {
        self.lanes.lock().get(key).map_or(0, |l| l.queue.len())
    }
}

/// The expiry task of one `UiLanes`: sleeps until the earliest start
/// deadline (or a new one is queued), then refuses what is overdue. It ends
/// with its lanes.
async fn expire_loop(lanes: Weak<UiLanes>, wake: Arc<tokio::sync::Notify>) {
    let mut next: Option<Instant> = None;
    loop {
        let sleep_until = next.unwrap_or_else(|| Instant::now() + EXPIRY_IDLE_CHECK);
        tokio::select! {
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(sleep_until)) => {}
            () = wake.notified() => {}
        }
        let Some(lanes) = lanes.upgrade() else {
            return;
        };
        next = lanes.expire_due(Instant::now());
    }
}

static GLOBAL: OnceLock<Arc<UiLanes>> = OnceLock::new();

/// The process-wide lanes.
pub fn global() -> &'static Arc<UiLanes> {
    GLOBAL.get_or_init(|| Arc::new(UiLanes::default()))
}

/// Records how long a UI handler ran. Durations go to the per-kind rate log;
/// a run over [`UI_HANDLER_BUDGET`] is counted and logged with ids only - the
/// params carry user content.
pub fn record_handler_duration(kind: &'static str, addon_id: &str, action_id: &str, took: Duration) {
    crate::services::pipeline_rate::note_duration(kind, addon_id, took);
    if took > UI_HANDLER_BUDGET {
        OVER_BUDGET_TOTAL.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            addon = %addon_id,
            action = %action_id,
            elapsed_ms = took.as_millis() as u64,
            budget_ms = UI_HANDLER_BUDGET.as_millis() as u64,
            "ui handler over budget"
        );
    }
}

/// Total of UI handler runs over budget since start (metrics export).
pub fn over_budget_total() -> u64 {
    OVER_BUDGET_TOTAL.load(Ordering::Relaxed)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn key() -> LaneKey {
        LaneKey {
            addon_id: "notes".into(),
            user_id: "u".into(),
            panel_id: "main".into(),
        }
    }

    type Log = Arc<Mutex<Vec<String>>>;

    fn job(
        conn: u64,
        action: &str,
        lane: ActionLane,
        id: &str,
        ran: &Log,
        rejected: &Log,
    ) -> (LaneJob, Arc<LaneTicket>) {
        let ticket = LaneTicket::new();
        let (ran, rejected) = (ran.clone(), rejected.clone());
        let (id_run, id_rej) = (id.to_owned(), id.to_owned());
        (
            LaneJob {
                connection_id: conn,
                supersede_key: Some(SupersedeKey::Action(action.to_owned())),
                lane,
                host_only: false,
                ticket: ticket.clone(),
                run: Box::new(move || ran.lock().push(id_run)),
                reject: Box::new(move |why| rejected.lock().push(format!("{id_rej}:{why:?}"))),
            },
            ticket,
        )
    }

    /// A job that holds the lane until released, so others queue behind it.
    fn gate(conn: u64, action: &str, lane: ActionLane) -> (LaneJob, mpsc::Sender<()>, Arc<LaneTicket>, mpsc::Receiver<()>) {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let ticket = LaneTicket::new();
        (
            LaneJob {
                connection_id: conn,
                supersede_key: Some(SupersedeKey::Action(action.to_owned())),
                lane,
                host_only: false,
                ticket: ticket.clone(),
                run: Box::new(move || {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv();
                }),
                reject: Box::new(|_| {}),
            },
            release_tx,
            ticket,
            started_rx,
        )
    }

    async fn wait_idle(lanes: &UiLanes) {
        for _ in 0..500 {
            if lanes.lanes.lock().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("lane did not drain");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn serial_lane_runs_concurrent_submits_in_admission_order() {
        let lanes = Arc::new(UiLanes::with_capacity(64));
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let admitted: Log = Default::default();
        let mut tasks = Vec::new();
        for i in 0..50 {
            let (lanes, ran, rejected, admitted) =
                (lanes.clone(), ran.clone(), rejected.clone(), admitted.clone());
            tasks.push(tokio::spawn(async move {
                let id = format!("j{i}");
                let (job, _) = job(1, "save", ActionLane::Serial, &id, &ran, &rejected);
                // The admission order is the order of `submit` calls; holding
                // the log lock across it records exactly that order.
                let mut log = admitted.lock();
                log.push(id);
                lanes.submit(key(), job);
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        wait_idle(&lanes).await;
        assert!(rejected.lock().is_empty());
        assert_eq!(ran.lock().len(), 50);
        assert_eq!(*ran.lock(), *admitted.lock());
    }

    /// Stream completions have their own room: a lane whose browser share is
    /// full still admits and runs one, and browser calls stay capped.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_completion_runs_when_browser_calls_fill_the_lane() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, _, started) = gate(1, "save", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();
        for i in 0..LANE_CAPACITY {
            let (j, _) = job(1, "save", ActionLane::Serial, &format!("u{i}"), &ran, &rejected);
            lanes.submit(key(), j);
        }
        let (over, _) = job(1, "save", ActionLane::Serial, "u-over", &ran, &rejected);
        lanes.submit(key(), over);
        assert_eq!(rejected.lock().len(), 1, "browser calls keep their cap");

        let (mut done, _) = job(1, "search_done", ActionLane::Serial, "completion", &ran, &rejected);
        done.host_only = true;
        lanes.submit(key(), done);
        assert_eq!(rejected.lock().len(), 1, "the completion was admitted");
        assert_eq!(lanes.queued(&key()), LANE_CAPACITY + 1);

        release.send(()).unwrap();
        wait_idle(&lanes).await;
        let ran = ran.lock();
        assert_eq!(ran.len(), LANE_CAPACITY + 1);
        assert_eq!(ran.last().map(String::as_str), Some("completion"), "FIFO order kept");
    }

    /// Host jobs are bounded too, by their own budget.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_jobs_have_their_own_cap() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, _, started) = gate(1, "save", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();
        for i in 0..=HOST_JOB_CAPACITY {
            let (mut j, _) = job(1, "done", ActionLane::Serial, &format!("h{i}"), &ran, &rejected);
            j.host_only = true;
            lanes.submit(key(), j);
        }
        assert_eq!(rejected.lock().len(), 1);
        // The browser share is untouched by them.
        let (user, _) = job(1, "save", ActionLane::Serial, "user", &ran, &rejected);
        lanes.submit(key(), user);
        assert_eq!(rejected.lock().len(), 1);
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(ran.lock().len(), HOST_JOB_CAPACITY + 1);
    }

    #[test]
    fn lane_deadlines() {
        assert_eq!(action_deadline(ActionLane::Serial), Duration::from_secs(2));
        assert_eq!(action_deadline(ActionLane::Latest), Duration::from_secs(2));
        assert_eq!(action_deadline(ActionLane::Stream), Duration::from_secs(120));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn latest_lane_runs_only_the_newest_queued_call() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, running_ticket, started) = gate(1, "open_note", ActionLane::Latest);
        lanes.submit(key(), blocker);
        started.recv().unwrap();

        for i in 1..=5 {
            let (j, _) = job(1, "open_note", ActionLane::Latest, &format!("n{i}"), &ran, &rejected);
            lanes.submit(key(), j);
        }
        // Each newer call superseded the running one and every queued one.
        assert!(running_ticket.is_superseded());
        assert_eq!(lanes.queued(&key()), 1);
        release.send(()).unwrap();
        wait_idle(&lanes).await;

        assert_eq!(*ran.lock(), vec!["n5".to_owned()]);
        assert_eq!(
            *rejected.lock(),
            (1..=4).map(|i| format!("n{i}:Superseded")).collect::<Vec<_>>()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_cancellation_stays_with_its_connection_epoch_and_intent() {
        use crate::addon::ui_session::ReadIntent;

        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (mut current, release, running, started) = gate(1, "find", ActionLane::Latest);
        current.supersede_key = Some(SupersedeKey::ServerFn("find".into()));
        let (mut next, queued) = job(1, "ctx", ActionLane::Latest, "ctx", &ran, &rejected);
        next.supersede_key = Some(SupersedeKey::ServerFn("ctx".into()));
        for (ticket, intent) in [(&running, 1), (&queued, 2)] {
            ticket
                .read
                .set(ReadIntent {
                    epoch: 7,
                    intent,
                    cancelled: tokio_util::sync::CancellationToken::new(),
                })
                .unwrap();
        }
        lanes.submit(key(), current);
        started.recv().unwrap();
        lanes.submit(key(), next);
        for intent in [1, 2] {
            lanes.cancel_read(&key(), 2, 7, intent);
            lanes.cancel_read(&key(), 1, 6, intent);
        }
        assert!(!running.is_superseded() && !queued.is_superseded());
        lanes.cancel_read(&key(), 1, 7, 2);
        lanes.cancel_read(&key(), 1, 7, 2);
        assert!(queued.is_superseded() && !running.is_superseded());
        assert_eq!(*rejected.lock(), vec!["ctx:Superseded"]);
        lanes.cancel_read(&key(), 1, 7, 1);
        assert!(running.read.get().unwrap().cancelled.is_cancelled());
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert!(ran.lock().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn latest_supersedes_only_the_same_action_of_the_same_connection() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, running_ticket, started) = gate(1, "busy", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();

        let (a, _) = job(1, "search", ActionLane::Latest, "a", &ran, &rejected);
        let (b, _) = job(2, "search", ActionLane::Latest, "b", &ran, &rejected);
        let (c, _) = job(1, "open", ActionLane::Latest, "c", &ran, &rejected);
        let (mut rpc, _) = job(1, "search", ActionLane::Latest, "rpc", &ran, &rejected);
        rpc.supersede_key = Some(SupersedeKey::ServerFn("search".into()));
        for j in [a, b, c, rpc] {
            lanes.submit(key(), j);
        }
        assert!(!running_ticket.is_superseded());
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(*ran.lock(), vec!["a", "b", "c", "rpc"]);
        assert!(rejected.lock().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_past_its_start_deadline_is_refused_while_the_lane_is_busy() {
        let lanes = Arc::new(UiLanes {
            queue_wait: Duration::from_millis(100),
            ..UiLanes::default()
        });
        let (ran, rejected) = (Log::default(), Log::default());
        let (running, release, _, started) = gate(1, "slow", ActionLane::Serial);
        lanes.submit(key(), running);
        started.recv().unwrap();
        let (mut waiting, _) = job(1, "save", ActionLane::Serial, "save", &ran, &rejected);
        waiting.supersede_key = Some(SupersedeKey::ServerFn("save".into()));
        lanes.submit(key(), waiting);
        for _ in 0..200 {
            if !rejected.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Refused while the job ahead of it still runs, not when it ends.
        assert_eq!(rejected.lock().as_slice(), ["save:Expired"]);
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert!(ran.lock().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_lane_rejects_at_once_without_blocking() {
        let lanes = Arc::new(UiLanes::with_capacity(3));
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, _, started) = gate(1, "busy", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();

        let before = std::time::Instant::now();
        for i in 0..5 {
            let (j, _) = job(1, "save", ActionLane::Serial, &format!("s{i}"), &ran, &rejected);
            lanes.submit(key(), j);
        }
        assert!(before.elapsed() < Duration::from_millis(500));
        assert_eq!(*rejected.lock(), vec!["s3:RateLimited", "s4:RateLimited"]);
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(*ran.lock(), vec!["s0", "s1", "s2"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_latest_call_refused_for_a_full_lane_supersedes_nothing() {
        let lanes = Arc::new(UiLanes::with_capacity(2));
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, running_ticket, started) = gate(1, "search", ActionLane::Latest);
        lanes.submit(key(), blocker);
        started.recv().unwrap();

        // The lane fills with other work of the connection ...
        for id in ["s1", "s2"] {
            let (j, _) = job(1, "save", ActionLane::Serial, id, &ran, &rejected);
            lanes.submit(key(), j);
        }
        // ... so a newer search cannot be admitted, and must not cancel the
        // running one on its way out.
        let (newer, _) = job(1, "search", ActionLane::Latest, "newer", &ran, &rejected);
        lanes.submit(key(), newer);
        assert!(!running_ticket.is_superseded());
        assert_eq!(*rejected.lock(), vec!["newer:RateLimited"]);
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(*ran.lock(), vec!["s1", "s2"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_latest_call_takes_the_place_of_the_queued_one_it_replaces() {
        let lanes = Arc::new(UiLanes::with_capacity(2));
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, _, started) = gate(1, "busy", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();
        let (save, _) = job(1, "save", ActionLane::Serial, "save", &ran, &rejected);
        let (older, _) = job(1, "search", ActionLane::Latest, "older", &ran, &rejected);
        let (newer, _) = job(1, "search", ActionLane::Latest, "newer", &ran, &rejected);
        for j in [save, older, newer] {
            lanes.submit(key(), j);
        }
        assert_eq!(*rejected.lock(), vec!["older:Superseded"]);
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(*ran.lock(), vec!["save", "newer"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_connection_caps_the_lanes_it_has_work_in() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let mut releases = Vec::new();
        for i in 0..MAX_LANES_PER_CONNECTION {
            let (blocker, release, _, started) = gate(1, "busy", ActionLane::Serial);
            lanes.submit(LaneKey { panel_id: format!("p{i}"), ..key() }, blocker);
            started.recv().unwrap();
            releases.push(release);
        }
        let (extra, _) = job(1, "save", ActionLane::Serial, "extra", &ran, &rejected);
        lanes.submit(LaneKey { panel_id: "one-more".into(), ..key() }, extra);
        assert_eq!(*rejected.lock(), vec!["extra:RateLimited"]);
        // A lane it already has still takes work, and another connection
        // has its own budget.
        let (same_lane, _) = job(1, "save", ActionLane::Serial, "same", &ran, &rejected);
        lanes.submit(LaneKey { panel_id: "p0".into(), ..key() }, same_lane);
        let (other, _) = job(2, "save", ActionLane::Serial, "other", &ran, &rejected);
        lanes.submit(LaneKey { panel_id: "one-more".into(), ..key() }, other);
        assert_eq!(rejected.lock().len(), 1);
        for release in releases {
            release.send(()).unwrap();
        }
        wait_idle(&lanes).await;
        let mut done = ran.lock().clone();
        done.sort();
        assert_eq!(done, vec!["other", "same"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_a_connection_discards_its_jobs_silently() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, running_ticket, started) = gate(7, "busy", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();

        let (gone, gone_ticket) = job(7, "save", ActionLane::Serial, "gone", &ran, &rejected);
        let (other, _) = job(8, "save", ActionLane::Serial, "other", &ran, &rejected);
        lanes.submit(key(), gone);
        lanes.submit(key(), other);
        lanes.drop_connection(7);

        assert!(running_ticket.is_superseded());
        assert!(gone_ticket.is_superseded());
        release.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(*ran.lock(), vec!["other"]);
        assert!(rejected.lock().is_empty(), "no ack to a closed connection");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lanes_of_different_panels_run_independently() {
        let lanes = Arc::new(UiLanes::default());
        let ran: Log = Default::default();
        let rejected: Log = Default::default();
        let (blocker, release, _, started) = gate(1, "busy", ActionLane::Serial);
        lanes.submit(key(), blocker);
        started.recv().unwrap();

        let other = LaneKey {
            panel_id: "graph".into(),
            ..key()
        };
        let (j, _) = job(1, "save", ActionLane::Serial, "graph", &ran, &rejected);
        lanes.submit(other.clone(), j);
        for _ in 0..200 {
            if !ran.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(*ran.lock(), vec!["graph"], "a busy panel must not hold another");
        release.send(()).unwrap();
        wait_idle(&lanes).await;
    }

    #[test]
    fn over_budget_runs_are_counted() {
        let before = over_budget_total();
        record_handler_duration("ui_action_serial", "notes", "save", Duration::from_millis(10));
        record_handler_duration("ui_action_serial", "notes", "save", Duration::from_secs(3));
        assert!(over_budget_total() > before);
    }
}
