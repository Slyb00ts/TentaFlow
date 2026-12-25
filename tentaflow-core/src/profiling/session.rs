//! One measurement of this server at a time: its sources are started together,
//! run until the time is up or somebody stops them, and leave one report.

use std::sync::Arc;
use std::time::Duration;

use futures::future::{join_all, select_all};
use parking_lot::Mutex;
use tentaflow_protocol::profiling::{
    CollectorRunInfo, CollectorStatus, DriftReport, ProfileReportV2, ProfileScope, ProfileTarget,
    ProfilingActiveSessionInfo, ProfilingCollectorStatus, ProfilingSkippedCollector,
    ProfilingStartResponse, MAX_PROFILE_DURATION_SECONDS, PROFILE_REPORT_V2_SCHEMA_VERSION,
};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::record::Recorder;
use super::sources::{Ask, Blocked, Cx, Source, ALL};
use super::storage::{SessionKind, SessionManifest, SkippedCollector, StorageError};
use super::tools::{self, Machine};
use super::PROFILE_STORAGE;
use crate::elevation::{ElevationError, ElevationRunner, ElevationToken};

/// `nsys` needs several seconds before it measures.
const START_TIME: Duration = Duration::from_secs(20);
/// A tool with a lot to write down gets this long before the report goes on
/// without it.
const SAVE_TIME: Duration = Duration::from_secs(300);

#[derive(thiserror::Error, Debug)]
pub enum SessionError {
    #[error("profiling.busy")]
    Busy,
    #[error("profiling.not_running")]
    NotRunning,
    #[error("profiling.scope: {0}")]
    Scope(String),
    #[error("profiling.{}: {}", .0.reason(), .0)]
    Password(#[from] ElevationError),
    #[error("profiling.nothing: {0}")]
    Nothing(String),
    #[error("{0}")]
    Storage(#[from] StorageError),
}

struct Active {
    info: ProfilingActiveSessionInfo,
    recorder: Option<Arc<Recorder>>,
    /// Where on the clock of the recorder the measurement begins.
    from: u64,
    end: CancellationToken,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// Holds the one place for a measurement and gives it back, whatever happens.
struct Place;

impl Place {
    fn take(info: ProfilingActiveSessionInfo) -> Option<Self> {
        let mut active = ACTIVE.lock();
        if active.is_some() {
            return None;
        }
        let end = CancellationToken::new();
        *active = Some(Active { info, recorder: None, from: 0, end });
        Some(Self)
    }

    fn change<R>(&self, f: impl FnOnce(&mut Active) -> R) -> Option<R> {
        ACTIVE.lock().as_mut().map(f)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // The sources of one that did not get to its end stop as well.
        if let Some(a) = ACTIVE.lock().take() {
            a.end.cancel();
        }
    }
}

/// The measurement that is starting, going on or being saved.
pub fn active() -> Option<ProfilingActiveSessionInfo> {
    ACTIVE.lock().as_ref().map(|a| {
        let mut info = a.info.clone();
        if let (Some(recorder), false) = (&a.recorder, info.saving) {
            info.elapsed_ns = recorder.now().saturating_sub(a.from);
        }
        info
    })
}

/// Ends the measurement. Its report is there once `active` gives `None`.
pub fn stop(session_id: &str) -> Result<(), SessionError> {
    match ACTIVE.lock().as_ref() {
        Some(a) if a.info.session_id == session_id => {
            a.end.cancel();
            Ok(())
        }
        _ => Err(SessionError::NotRunning),
    }
}

/// What each source needs on this server. For the whole server, as that needs
/// the most.
pub fn sources(machine: &Machine) -> Vec<ProfilingCollectorStatus> {
    let check = |s: &Source, root| {
        s.check(&Ask { machine, target: &ProfileTarget::SystemWide, root })
    };
    ALL.iter()
        .map(|s| {
            let blocked = check(s, true).err();
            ProfilingCollectorStatus {
                id: s.id.into(),
                name: s.id.into(),
                available: blocked.is_none(),
                version: s.tool.and_then(tools::version),
                path: s.tool.and_then(tools::find).map(|p| p.to_string_lossy().into_owned()),
                needs_sudo: check(s, false) == Err(Blocked::Password),
                note: blocked.map(|b| b.as_str().into()),
                flags: s.gives,
                program: s.tool.map(Into::into),
            }
        })
        .collect()
}

struct Running {
    source: &'static Source,
    /// Its place among the sources of the report.
    at: usize,
    task: JoinHandle<Result<(), String>>,
}

pub async fn start(
    node_id: String,
    mut scope: ProfileScope,
    label: String,
    password: Option<ElevationToken>,
) -> Result<ProfilingStartResponse, SessionError> {
    scope.label = label.clone();
    scope.validate().map_err(|e| SessionError::Scope(e.to_string()))?;
    if scope.duration_seconds == 0 {
        // Somebody may forget to stop it.
        scope.duration_seconds = MAX_PROFILE_DURATION_SECONDS;
    }
    let session_id = uuid::Uuid::new_v4().simple().to_string();
    let place = Place::take(ProfilingActiveSessionInfo {
        session_id: session_id.clone(),
        node_id: node_id.clone(),
        label,
        started_at_unix_ns: 0,
        planned_duration_ns: u64::from(scope.duration_seconds) * 1_000_000_000,
        elapsed_ns: 0,
        collectors_running: Vec::new(),
        collectors_skipped: Vec::new(),
        saving: false,
    })
    .ok_or(SessionError::Busy)?;

    if let Some(password) = &password {
        ElevationRunner::validate_sudo(password).await?;
    }
    let scope = Arc::new(scope);
    let root = password.is_some() || is_root();
    let (machine, chosen) = {
        let scope = Arc::clone(&scope);
        tokio::task::spawn_blocking(move || {
            let machine = Machine::read();
            let ask = Ask { machine: &machine, target: &scope.target, root };
            let chosen: Vec<_> = ALL
                .iter()
                .filter(|s| s.gives & scope.sources.0 != 0)
                .map(|s| (s, s.check(&ask)))
                .collect();
            (machine, chosen)
        })
        .await
        .map_err(|e| SessionError::Nothing(e.to_string()))?
    };

    let storage = &PROFILE_STORAGE;
    storage.remove_unfinished(&node_id).await?;
    let machine = Arc::new(machine);
    let password = password.map(Arc::new);
    let recorder = Arc::new(Recorder::new());
    let notes = Arc::new(Mutex::new(Vec::new()));
    let end = place.change(|a| a.end.clone()).unwrap_or_default();
    let mut report: Vec<CollectorRunInfo> = Vec::new();
    let mut starting = Vec::new();
    for (source, check) in chosen {
        let at = report.len();
        report.push(CollectorRunInfo {
            id: source.id.into(),
            status: match check {
                Ok(()) => CollectorStatus::Used,
                Err(Blocked::Password) => CollectorStatus::SkippedRequiresElevation,
                Err(why) => CollectorStatus::SkippedUnavailable(why.as_str().into()),
            },
            samples_collected: 0,
            raw_size_bytes: 0,
            primary_category: source.main,
            duration_ns: 0,
        });
        if check.is_err() {
            continue;
        }
        let (ready, is_ready) = oneshot::channel();
        let cx = Cx {
            scope: Arc::clone(&scope),
            machine: Arc::clone(&machine),
            dir: storage.collector_raw_dir(&node_id, &session_id, source.id).await?,
            source: at as u16,
            recorder: Arc::clone(&recorder),
            password: password.clone(),
            end: end.clone(),
            ready: Mutex::new(Some(ready)),
            notes: Arc::clone(&notes),
        };
        starting.push((Running { source, at, task: tokio::spawn(source.start(cx)) }, is_ready));
    }

    // One that is slow is counted as running; one that gave up tells why.
    let started = join_all(starting.into_iter().map(|(run, is_ready)| async move {
        let gave_up = matches!(tokio::time::timeout(START_TIME, is_ready).await, Ok(Err(_)));
        (run, gave_up)
    }))
    .await;
    let mut running = Vec::new();
    for (run, gave_up) in started {
        if gave_up {
            let why = run.task.await.map_err(|e| e.to_string()).and_then(|r| r).err();
            let why = why.unwrap_or_else(|| "ended at once".into());
            tracing::warn!(source = run.source.id, "measuring did not start: {why}");
            report[run.at].status = CollectorStatus::Failed(why);
        } else {
            running.push(run);
        }
    }
    let skipped: Vec<_> = report.iter().filter_map(skipped).collect();
    if running.is_empty() {
        storage.delete_session(&node_id, &session_id).await?;
        let why = skipped.iter().map(|s| format!("{}: {}", s.id, s.reason)).collect::<Vec<_>>();
        return Err(SessionError::Nothing(why.join("; ")));
    }

    let from = recorder.now();
    let answer = ProfilingStartResponse {
        session_id,
        started_at_unix_ns: recorder.started_unix_ns + from,
        collectors_started: running.iter().map(|r| r.source.id.to_owned()).collect(),
        collectors_skipped: skipped,
    };
    place.change(|a| {
        a.info.started_at_unix_ns = answer.started_at_unix_ns;
        a.info.collectors_running = answer.collectors_started.clone();
        a.info.collectors_skipped = answer.collectors_skipped.clone();
        a.recorder = Some(Arc::clone(&recorder));
        a.from = from;
    });
    let lead = Lead { place, node_id, scope, machine, recorder, from, notes, end, report, running };
    tokio::spawn(lead.follow(answer.session_id.clone()));
    Ok(answer)
}

fn skipped(source: &CollectorRunInfo) -> Option<ProfilingSkippedCollector> {
    let reason = match &source.status {
        CollectorStatus::Used => return None,
        CollectorStatus::SkippedRequiresElevation => Blocked::Password.as_str().to_owned(),
        CollectorStatus::SkippedUnavailable(why) | CollectorStatus::Failed(why) => why.clone(),
    };
    Some(ProfilingSkippedCollector { id: source.id.clone(), reason })
}

/// Sees a started measurement through to its report.
struct Lead {
    place: Place,
    node_id: String,
    scope: Arc<ProfileScope>,
    machine: Arc<Machine>,
    recorder: Arc<Recorder>,
    from: u64,
    notes: Arc<Mutex<Vec<String>>>,
    end: CancellationToken,
    report: Vec<CollectorRunInfo>,
    running: Vec<Running>,
}

impl Lead {
    async fn follow(mut self, session_id: String) {
        let time = Duration::from_secs(self.scope.duration_seconds.into());
        // The basic sources run to the end, so when they are gone nothing is.
        let all_gone = async {
            let mut tasks: Vec<_> = self.running.iter_mut().map(|r| &mut r.task).collect();
            let mut results = Vec::new();
            while !tasks.is_empty() {
                let (result, _, rest) = select_all(tasks).await;
                results.push(result.is_ok());
                tasks = rest;
            }
        };
        tokio::select! {
            () = tokio::time::sleep(time) => {}
            () = self.end.cancelled() => {}
            () = all_gone => {}
        }
        let duration_ns = self.recorder.now().saturating_sub(self.from);
        self.end.cancel();
        self.place.change(|a| {
            a.info.saving = true;
            a.info.elapsed_ns = duration_ns;
        });
        if let Err(e) = self.save(&session_id, duration_ns).await {
            tracing::error!(session = session_id, "the measurement could not be saved: {e}");
            let _ = PROFILE_STORAGE.delete_session(&self.node_id, &session_id).await;
        }
    }

    async fn save(&mut self, session_id: &str, duration_ns: u64) -> Result<(), StorageError> {
        let mut report = std::mem::take(&mut self.report);
        let ended = std::mem::take(&mut self.running).into_iter().map(|mut run| async move {
            let result = match tokio::time::timeout(SAVE_TIME, &mut run.task).await {
                Ok(done) => done.map_err(|e| e.to_string()).and_then(|r| r),
                Err(_) => {
                    run.task.abort();
                    Err("did not finish in time".to_owned())
                }
            };
            (run.at, result)
        });
        for (at, result) in join_all(ended).await {
            if let Err(why) = result {
                tracing::warn!(source = report[at].id, "measuring failed: {why}");
                report[at].status = CollectorStatus::Failed(why);
            }
        }

        let storage = &PROFILE_STORAGE;
        let written = self.recorder.finish(self.from);
        for (at, source) in report.iter_mut().enumerate() {
            if source.status != CollectorStatus::Used {
                continue;
            }
            source.samples_collected =
                written.events.iter().filter(|e| usize::from(e.source_idx) == at).count() as u64;
            source.raw_size_bytes = storage.raw_size(&self.node_id, session_id, &source.id).await?;
            source.duration_ns = duration_ns;
        }
        if let Err(e) = storage.enforce_size_cap(&self.node_id, session_id).await {
            tracing::warn!(session = session_id, "{e}");
        }

        let started_unix_ns = self.recorder.started_unix_ns + self.from;
        let mut warnings = std::mem::take(&mut *self.notes.lock());
        warnings.sort();
        warnings.dedup();
        let manifest = SessionManifest {
            schema_version: 0,
            session_id: session_id.to_owned(),
            label: self.scope.label.clone(),
            node_id: self.node_id.clone(),
            kind: SessionKind::MultiSource,
            started_at: chrono::DateTime::from_timestamp_nanos(started_unix_ns as i64)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            duration_ns,
            scope: serde_json::to_value(&*self.scope).unwrap_or_default(),
            collectors_used: report
                .iter()
                .filter(|s| s.status == CollectorStatus::Used)
                .map(|s| s.id.clone())
                .collect(),
            collectors_skipped: report
                .iter()
                .filter_map(skipped)
                .map(|s| SkippedCollector { id: s.id, reason: s.reason })
                .collect(),
            size_bytes: 0,
            warnings: warnings.clone(),
        };
        let report = ProfileReportV2 {
            schema_version: PROFILE_REPORT_V2_SCHEMA_VERSION,
            session_id: session_id.to_owned(),
            node_id: self.node_id.clone(),
            scope: (*self.scope).clone(),
            t0_monotonic_ns: 0,
            t0_wallclock_unix_ns: started_unix_ns,
            duration_ns,
            collectors: report,
            events: written.events,
            frames: written.frames,
            stacks: written.stacks,
            names: written.names,
            // Everything is stamped with one clock.
            drift_report: DriftReport::empty(),
            warnings,
            machine: self.machine.info.clone(),
        };
        storage.write_session(&self.node_id, session_id, &manifest, &report).await?;
        storage.enforce_fifo(&self.node_id).await?;
        Ok(())
    }
}

#[cfg(unix)]
pub fn is_root() -> bool {
    super::shell::is_root()
}

#[cfg(not(unix))]
pub fn is_root() -> bool {
    false
}
