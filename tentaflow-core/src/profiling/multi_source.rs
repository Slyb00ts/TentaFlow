// =============================================================================
// File: multi_source.rs - Orchestrator that runs multiple ProfileCollectors in
// parallel, merges their TimelineEvents into a single ProfileReportV2, and
// persists via ProfileStorage.
// =============================================================================

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use tokio::sync::{oneshot, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, info, warn};

use tentaflow_protocol::profiling::{
    ClockSamples, CollectorRunInfo, CollectorStatus, DriftReport, EventCategory, EventPayload,
    Frame, ProfileReportV2, ProfileScope, TimelineEvent, DRIFT_TOLERANCE_NS,
    PROFILE_REPORT_V2_SCHEMA_VERSION,
};

use crate::profiling::collectors::{
    CollectorParser, CollectorRegistry, ElevationKind, ElevationToken, FrameInterner, FrameKey,
    NameInterner, ProbeResult, ProfileCollector, RunningCollector, SessionCtx,
};
use crate::profiling::storage::{
    ProfileStorage, SessionKind, SessionManifest, SkippedCollector, StorageError,
};

// -----------------------------------------------------------------------------
// Public types
// -----------------------------------------------------------------------------

#[derive(thiserror::Error, Debug)]
pub enum SessionError {
    #[error("another session is already active")]
    AlreadyActive,
    #[error("no collectors available for the requested scope")]
    NoCollectorsAvailable,
    #[error("all collectors failed to start")]
    AllCollectorsFailed,
    #[error("invalid scope: {0}")]
    InvalidScope(String),
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    #[error("collector start: id={id} error={error}")]
    CollectorStartFailure { id: String, error: String },
    #[error("session handle is stale (orchestrator no longer tracks it)")]
    StaleHandle,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("merge: {0}")]
    Merge(String),
}

/// Lightweight reference returned from `start`. Re-validated against the
/// orchestrator's `epoch` counter on every method that consumes it.
#[derive(Debug, Clone)]
pub struct SessionHandle {
    pub session_id: String,
    pub node_id: String,
    pub started_at_monotonic: Instant,
    epoch: u64,
}

#[derive(Debug, Clone)]
pub struct ActiveSessionInfo {
    pub session_id: String,
    pub node_id: String,
    pub label: String,
    pub started_at_unix_ns: u64,
    pub planned_duration_ns: u64,
    pub elapsed_ns: u64,
    pub collectors_running: Vec<String>,
    pub collectors_skipped: Vec<SkippedCollector>,
}

/// Maps `collector_id` to its parser implementation.
pub struct ParserRegistry {
    parsers: HashMap<String, Arc<dyn CollectorParser>>,
}

impl ParserRegistry {
    pub fn new() -> Self {
        Self {
            parsers: HashMap::new(),
        }
    }

    pub fn register(&mut self, collector_id: String, parser: Arc<dyn CollectorParser>) {
        self.parsers.insert(collector_id, parser);
    }

    pub fn get(&self, collector_id: &str) -> Option<Arc<dyn CollectorParser>> {
        self.parsers.get(collector_id).cloned()
    }

    /// Build a registry pre-populated with parsers for every collector
    /// currently registered by `CollectorRegistry::discover()`.
    pub fn default_registry() -> Self {
        use crate::profiling::collectors as c;
        let mut r = Self::new();
        // NVIDIA Nsight Systems SQLite parser.
        r.register("nvidia.nsys.gpu".to_string(), Arc::new(c::NvidiaNsysParser));
        // Linux no-priv parsers. Moduly c::linux/c::linux_gpu sa cfg-gated do
        // target_os="linux" w collectors/mod.rs, wiec rejestracje musza byc
        // tak samo gated zeby cross-compile na Windows/macOS sie udal.
        #[cfg(target_os = "linux")]
        {
            r.register(
                "linux.proc.cpu_util".to_string(),
                Arc::new(c::linux::cpu_util::LinuxProcCpuUtilParser),
            );
            r.register(
                "linux.perf.cpu_sampling".to_string(),
                Arc::new(c::linux::perf_sampling::LinuxPerfSamplingParser),
            );
            r.register(
                "linux.perf.pmu_counters".to_string(),
                Arc::new(c::linux::perf_counters::LinuxPerfCountersParser),
            );
            r.register(
                "linux.proc.ram".to_string(),
                Arc::new(c::linux::ram::LinuxProcRamParser),
            );
            r.register(
                "linux.iostat.disk".to_string(),
                Arc::new(c::linux::disk::LinuxIostatDiskParser),
            );
            r.register(
                "linux.rapl.power".to_string(),
                Arc::new(c::linux::rapl_power::LinuxRaplPowerParser),
            );
            r.register(
                "linux.nvsmi.gpu_util".to_string(),
                Arc::new(c::linux::nvsmi_gpu::LinuxNvsmiGpuParser),
            );
            r.register(
                "linux.netdev".to_string(),
                Arc::new(c::linux::netdev::LinuxNetdevParser),
            );
            r.register(
                "linux.proc.top_processes".to_string(),
                Arc::new(c::linux::top_processes::LinuxTopProcessesParser),
            );
            r.register(
                "linux.uncore.imc".to_string(),
                Arc::new(c::linux::uncore_imc::LinuxUncoreImcParser),
            );
            // Linux GPU vendor parsers.
            r.register(
                "linux.rocsmi.gpu_util".to_string(),
                Arc::new(c::linux_gpu::rocsmi_util::LinuxRocmSmiGpuParser),
            );
            r.register(
                "linux.rocprof.gpu_kernels".to_string(),
                Arc::new(c::linux_gpu::rocprof_kernels::LinuxRocprofKernelsParser),
            );
            r.register(
                "linux.intel_gpu_top.gpu".to_string(),
                Arc::new(c::linux_gpu::intel_gpu_top::LinuxIntelGpuTopParser),
            );
        }
        // macOS parsers.
        #[cfg(target_os = "macos")]
        {
            r.register(
                "macos.vm_stat.ram".to_string(),
                Arc::new(c::macos::vm_stat_ram::MacosVmStatRamParser),
            );
            r.register(
                "macos.iostat.disk".to_string(),
                Arc::new(c::macos::iostat_disk::MacosIostatDiskParser),
            );
            r.register(
                "macos.powermetrics.power".to_string(),
                Arc::new(c::macos::powermetrics_power::MacosPowermetricsPowerParser),
            );
            r.register(
                "macos.powermetrics.gpu".to_string(),
                Arc::new(c::macos::powermetrics_gpu::MacosPowermetricsGpuParser),
            );
        }
        // Windows PDH parsers.
        #[cfg(target_os = "windows")]
        {
            r.register(
                "windows.pdh.cpu_util".to_string(),
                Arc::new(c::windows::pdh_cpu_util::WindowsPdhCpuUtilParser),
            );
            r.register(
                "windows.pdh.ram".to_string(),
                Arc::new(c::windows::pdh_ram::WindowsPdhRamParser),
            );
            r.register(
                "windows.pdh.disk".to_string(),
                Arc::new(c::windows::pdh_disk::WindowsPdhDiskParser),
            );
            r.register(
                "windows.pdh.gpu".to_string(),
                Arc::new(c::windows::pdh_gpu::WindowsPdhGpuParser),
            );
        }
        r
    }
}

impl Default for ParserRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// -----------------------------------------------------------------------------
// Internal state
// -----------------------------------------------------------------------------

struct WatchdogControl {
    cancel_tx: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

struct ActiveSessionState {
    session_id: String,
    node_id: String,
    label: String,
    scope: ProfileScope,
    epoch: u64,
    t0_wallclock_unix_ns: u64,
    t0_instant: Instant,
    planned_duration_ns: u64,
    running: HashMap<String, Box<dyn RunningCollector>>,
    /// Per-collector primary category, captured at start-time so we can build
    /// `CollectorRunInfo` after the running handle has been consumed.
    primary_categories: HashMap<String, EventCategory>,
    skipped: Vec<SkippedCollector>,
    /// Pre-computed status for skipped collectors, mirroring `skipped` order.
    skipped_statuses: Vec<CollectorStatus>,
    watchdog: Option<WatchdogControl>,
    parsers: Arc<ParserRegistry>,
    started_at_iso: String,
}

// -----------------------------------------------------------------------------
// Orchestrator
// -----------------------------------------------------------------------------

pub struct MultiSourceSession {
    storage: Arc<ProfileStorage>,
    registry: Arc<CollectorRegistry>,
    active: Mutex<Option<ActiveSessionState>>,
    epoch_counter: AtomicU64,
}

impl MultiSourceSession {
    pub fn new(storage: Arc<ProfileStorage>, registry: Arc<CollectorRegistry>) -> Arc<Self> {
        Arc::new(Self {
            storage,
            registry,
            active: Mutex::new(None),
            epoch_counter: AtomicU64::new(0),
        })
    }

    pub async fn is_active(&self) -> bool {
        self.active.lock().await.is_some()
    }

    pub async fn active_info(&self) -> Option<ActiveSessionInfo> {
        let guard = self.active.lock().await;
        guard.as_ref().map(|s| ActiveSessionInfo {
            session_id: s.session_id.clone(),
            node_id: s.node_id.clone(),
            label: s.label.clone(),
            started_at_unix_ns: s.t0_wallclock_unix_ns,
            planned_duration_ns: s.planned_duration_ns,
            elapsed_ns: s.t0_instant.elapsed().as_nanos() as u64,
            collectors_running: s.running.keys().cloned().collect(),
            collectors_skipped: s.skipped.clone(),
        })
    }

    /// Start a new session.
    pub async fn start(
        self: Arc<Self>,
        scope: ProfileScope,
        node_id: String,
        session_id: String,
        label: String,
        elevation: Option<Arc<ElevationToken>>,
        parsers: Arc<ParserRegistry>,
    ) -> Result<SessionHandle, SessionError> {
        scope
            .validate()
            .map_err(|e| SessionError::InvalidScope(e.to_string()))?;

        let mut guard = self.active.lock().await;
        if guard.is_some() {
            return Err(SessionError::AlreadyActive);
        }

        let epoch = self.epoch_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let session_dir = self.storage.session_dir(&node_id, &session_id).await?;
        let _ = session_dir; // Side-effect: directory is created.

        let t0_instant = Instant::now();
        let t0_wallclock_unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let started_at_iso = DateTime::<Utc>::from_timestamp(
            (t0_wallclock_unix_ns / 1_000_000_000) as i64,
            (t0_wallclock_unix_ns % 1_000_000_000) as u32,
        )
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).expect("epoch"))
        .to_rfc3339();

        // Filter by host platform + requested sources + GPU vendor selector.
        let candidates = self
            .registry
            .filter_for_scope(scope.sources.0, &scope.gpu_targets);

        let mut skipped: Vec<SkippedCollector> = Vec::new();
        let mut skipped_statuses: Vec<CollectorStatus> = Vec::new();
        let mut admitted: Vec<Arc<dyn ProfileCollector>> = Vec::new();
        let mut had_any_candidate = false;

        for c in candidates {
            had_any_candidate = true;
            match c.probe() {
                ProbeResult::Available { .. } => admitted.push(c),
                ProbeResult::NeedsElevation { kind, reason } => match elevation.as_ref() {
                    Some(tok) if tok.kind() == kind && kind != ElevationKind::None => {
                        admitted.push(c);
                    }
                    _ => {
                        let r = format!("elevation required (kind={kind:?}): {reason}");
                        skipped.push(SkippedCollector {
                            id: c.id().to_string(),
                            reason: r,
                        });
                        skipped_statuses.push(CollectorStatus::SkippedRequiresElevation);
                    }
                },
                ProbeResult::Unavailable { reason } => {
                    skipped.push(SkippedCollector {
                        id: c.id().to_string(),
                        reason: reason.clone(),
                    });
                    skipped_statuses.push(CollectorStatus::SkippedUnavailable(reason));
                }
            }
        }

        if !had_any_candidate || admitted.is_empty() {
            return Err(SessionError::NoCollectorsAvailable);
        }

        // Spawn collectors. Failure to start is recorded but not fatal unless ALL fail.
        let planned_duration_ns = (scope.duration_seconds as u64).saturating_mul(1_000_000_000);
        let target_pid = match scope.target {
            tentaflow_protocol::profiling::ProfileTarget::Pid(p) => Some(p),
            _ => None,
        };

        let mut running: HashMap<String, Box<dyn RunningCollector>> = HashMap::new();
        let mut primary_categories: HashMap<String, EventCategory> = HashMap::new();
        let mut start_failures = 0usize;
        let candidate_count = admitted.len();

        for c in admitted {
            let id = c.id().to_string();
            let cap = c.capability();
            let primary = cap
                .categories
                .first()
                .copied()
                .unwrap_or(EventCategory::Custom);
            let raw_dir = self
                .storage
                .collector_raw_dir(&node_id, &session_id, &id)
                .await?;
            let ctx = SessionCtx {
                session_id: session_id.clone(),
                t0_monotonic_ns: 0,
                t0_wallclock_unix_ns,
                output_dir: raw_dir,
                scope: scope.clone(),
                target_pid,
                elevation: elevation.clone(),
                planned_duration_ns,
            };
            match c.start(ctx) {
                Ok(handle) => {
                    running.insert(id.clone(), handle);
                    primary_categories.insert(id, primary);
                }
                Err(e) => {
                    let msg = format!("start failed: {e}");
                    warn!(collector = %id, error = %e, "collector failed to start");
                    skipped.push(SkippedCollector {
                        id: id.clone(),
                        reason: msg.clone(),
                    });
                    skipped_statuses.push(CollectorStatus::Failed(msg));
                    start_failures += 1;
                }
            }
        }

        if start_failures == candidate_count {
            // All admitted collectors failed to start - clean up created dirs.
            let _ = self.storage.delete_session(&node_id, &session_id).await;
            return Err(SessionError::AllCollectorsFailed);
        }

        // Watchdog (auto-stop) when duration > 0.
        let watchdog = if planned_duration_ns > 0 {
            let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
            let self_arc = Arc::clone(&self);
            let handle_clone = SessionHandle {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                started_at_monotonic: t0_instant,
                epoch,
            };
            let dur = Duration::from_nanos(planned_duration_ns);
            let join = tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(dur) => {
                        info!(
                            session_id = %handle_clone.session_id,
                            "watchdog auto-stop firing"
                        );
                        if let Err(e) = self_arc.stop(handle_clone).await {
                            warn!(error = %e, "watchdog auto-stop failed");
                        }
                    }
                    _ = cancel_rx => {
                        debug!("watchdog cancelled");
                    }
                }
            });
            Some(WatchdogControl {
                cancel_tx: Some(cancel_tx),
                handle: join,
            })
        } else {
            None
        };

        let state = ActiveSessionState {
            session_id: session_id.clone(),
            node_id: node_id.clone(),
            label,
            scope,
            epoch,
            t0_wallclock_unix_ns,
            t0_instant,
            planned_duration_ns,
            running,
            primary_categories,
            skipped,
            skipped_statuses,
            watchdog,
            parsers,
            started_at_iso,
        };

        *guard = Some(state);

        Ok(SessionHandle {
            session_id,
            node_id,
            started_at_monotonic: t0_instant,
            epoch,
        })
    }

    /// Stop the currently active session by its public `session_id`. Used by
    /// callers that hold the id but not the original `SessionHandle` (e.g. the
    /// dispatch layer where the handle is process-local). Returns `StaleHandle`
    /// when no session matches.
    pub async fn stop_by_id(
        self: Arc<Self>,
        session_id: &str,
    ) -> Result<ProfileReportV2, SessionError> {
        let epoch = {
            let guard = self.active.lock().await;
            match guard.as_ref() {
                Some(s) if s.session_id == session_id => s.epoch,
                _ => return Err(SessionError::StaleHandle),
            }
        };
        let handle = SessionHandle {
            session_id: session_id.to_string(),
            node_id: String::new(),
            started_at_monotonic: Instant::now(),
            epoch,
        };
        self.stop(handle).await
    }

    /// Stop the active session, run parsers, merge timelines and persist the report.
    pub async fn stop(
        self: Arc<Self>,
        handle: SessionHandle,
    ) -> Result<ProfileReportV2, SessionError> {
        let state = {
            let mut guard = self.active.lock().await;
            match guard.take() {
                Some(s) if s.epoch == handle.epoch => s,
                Some(other) => {
                    // Put back the foreign session and report stale.
                    *guard = Some(other);
                    return Err(SessionError::StaleHandle);
                }
                None => return Err(SessionError::StaleHandle),
            }
        };

        // Cancel watchdog if pending. Sygnal przez oneshot jest wystarczajacy:
        //   - jezeli watchdog jeszcze spi w sleep -> cancel_rx.recv wybudza go,
        //     wybiera cancel branch, exit czysto (NIE wywoluje stop()).
        //   - jezeli watchdog wlasnie odpala stop() -> oneshot.send() failuje
        //     (channel zamkniety przy drop'ie cancel_rx) ale to OK - jestesmy
        //     juz w stop() tej samej sesji, robimy reszte work'u.
        //
        // CRITICAL: NIE wywolujemy wd.handle.abort()! Gdy stop() jest wywolane
        // przez watchdog (auto-stop), wd.handle to JoinHandle TEGO task'u.
        // abort() killuje biezacy task przy najblizszym .await -> reszta stop()
        // (collector merge + write_session) NIGDY nie sie wykona -> summary.bin
        // nie zapisany -> sesja "Failed to load report: NotFound summary.bin".
        // Drop'owanie WatchdogControl bez abort detacha task; on dokonczy swoj
        // select branch i exit'uje czysto.
        if let Some(mut wd) = state.watchdog {
            if let Some(tx) = wd.cancel_tx.take() {
                let _ = tx.send(());
            }
            drop(wd);
        }

        let duration_ns = state.t0_instant.elapsed().as_nanos() as u64;

        // Preserve the original collector order so source_idx assignments stay
        // deterministic regardless of how `JoinSet` happens to schedule tasks.
        let collector_order: Vec<String> = state.running.keys().cloned().collect();

        // Phase 1: stop every collector concurrently on the blocking pool.
        // For 17 collectors with 50–500 ms shutdown cost each this turns a
        // sequential ~8 s tail into the time of the slowest single stop.
        let mut stop_set: JoinSet<(
            String,
            Result<crate::profiling::collectors::RawCapture, String>,
        )> = JoinSet::new();
        for (id, handle) in state.running {
            stop_set.spawn_blocking(move || {
                let res = match handle.stop() {
                    Ok(rc) => Ok(rc),
                    Err(e) => Err(e.to_string()),
                };
                (id, res)
            });
        }
        let mut raw_by_id: HashMap<
            String,
            Result<crate::profiling::collectors::RawCapture, String>,
        > = HashMap::with_capacity(collector_order.len());
        while let Some(joined) = stop_set.join_next().await {
            match joined {
                Ok((id, res)) => {
                    raw_by_id.insert(id, res);
                }
                Err(e) => {
                    // The join itself failed (panic/cancel). We cannot map it
                    // to a specific collector id, so record under a synthetic
                    // key that the merge loop will surface as a warning row.
                    let id = format!("unknown.collector.join_failure.{}", raw_by_id.len());
                    raw_by_id.insert(id, Err(format!("join: {e}")));
                }
            }
        }
        let mut raw_results: Vec<(
            String,
            Result<crate::profiling::collectors::RawCapture, String>,
        )> = Vec::with_capacity(collector_order.len());
        for id in &collector_order {
            if let Some(r) = raw_by_id.remove(id) {
                raw_results.push((id.clone(), r));
            }
        }
        // Append any leftover entries (e.g. join_failure synthetic ids) so
        // they still surface as warnings later.
        raw_results.extend(raw_by_id);

        // Per-collector parse with local interners. Then merge.
        let mut final_names = NameInterner::new();
        let mut final_frames = FrameInterner::new();
        let mut all_events: Vec<TimelineEvent> = Vec::new();
        let mut collectors_info: Vec<CollectorRunInfo> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut per_collector_clocks: Vec<ClockSamples> = Vec::new();

        // Build list of (id, primary_category) for stable source_idx ordering.
        let mut source_order: Vec<String> = raw_results.iter().map(|(id, _)| id.clone()).collect();
        // Append skipped at the end, so source_idx of running collectors stays stable.
        source_order.extend(state.skipped.iter().map(|s| s.id.clone()));

        let mut idx_of: HashMap<String, u16> = HashMap::new();
        for (i, id) in source_order.iter().enumerate() {
            let i_u16 =
                u16::try_from(i).map_err(|_| SessionError::Merge("too many collectors".into()))?;
            idx_of.insert(id.clone(), i_u16);
        }

        // Phase 2: pre-resolve raw_dir for every collector that produced a
        // capture. Resolving sequentially is cheap (each call is a couple of
        // mkdir-p + symlink_metadata) - concurrency would only add task
        // overhead. Failures here are non-fatal: parsing continues with raw_size=0.
        let mut raw_dirs: HashMap<String, std::path::PathBuf> = HashMap::new();
        for (collector_id, raw_or_err) in raw_results.iter() {
            if raw_or_err.is_ok() {
                if let Ok(p) = self
                    .storage
                    .collector_raw_dir(&state.node_id, &state.session_id, collector_id)
                    .await
                {
                    raw_dirs.insert(collector_id.clone(), p);
                }
            }
        }

        // Phase 3: parse every successful capture in parallel on the blocking
        // pool. Each task carries everything it needs (parser, ctx, raw)
        // and returns its local interners + computed raw_size; the main task
        // merges the results sequentially (cheap O(events)).
        struct ParseOutcome {
            collector_id: String,
            samples: u64,
            raw_size: u64,
            // None = no parser registered (raw artifacts retained, no events).
            parsed: Option<Result<ParsedFragment, String>>,
            clock_samples: ClockSamples,
        }
        struct ParsedFragment {
            events: Vec<TimelineEvent>,
            local_names: Vec<String>,
            local_frames: Vec<Frame>,
            local_stacks: Vec<Vec<u32>>,
        }

        let mut parse_set: JoinSet<ParseOutcome> = JoinSet::new();
        let mut stop_failures: Vec<(String, String)> = Vec::new();

        for (collector_id, raw_or_err) in raw_results {
            match raw_or_err {
                Err(err_msg) => {
                    stop_failures.push((collector_id, err_msg));
                }
                Ok(raw) => {
                    let raw_dir = raw_dirs.get(&collector_id).cloned();
                    let parser = state.parsers.get(&collector_id);
                    let ctx = SessionCtx {
                        session_id: state.session_id.clone(),
                        t0_monotonic_ns: 0,
                        t0_wallclock_unix_ns: state.t0_wallclock_unix_ns,
                        output_dir: raw_dir.clone().unwrap_or_default(),
                        scope: state.scope.clone(),
                        target_pid: match state.scope.target {
                            tentaflow_protocol::profiling::ProfileTarget::Pid(p) => Some(p),
                            _ => None,
                        },
                        elevation: None,
                        planned_duration_ns: state.planned_duration_ns,
                    };
                    parse_set.spawn_blocking(move || {
                        let samples = raw.samples_observed;
                        let raw_size = raw_dir
                            .as_ref()
                            .and_then(|p| compute_dir_size_blocking(p.clone()).ok())
                            .unwrap_or(0);
                        let clock_samples = raw.clock_samples.clone();

                        let parsed = parser.map(|p| {
                            let mut local_names = NameInterner::new();
                            let mut local_frames = FrameInterner::new();
                            match p.parse(raw, &ctx, &mut local_names, &mut local_frames) {
                                Ok(events) => {
                                    let names_vec = local_names.into_vec();
                                    let (frames_vec, stacks_vec) = local_frames.into_parts();
                                    Ok(ParsedFragment {
                                        events,
                                        local_names: names_vec,
                                        local_frames: frames_vec,
                                        local_stacks: stacks_vec,
                                    })
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        });

                        ParseOutcome {
                            collector_id,
                            samples,
                            raw_size,
                            parsed,
                            clock_samples,
                        }
                    });
                }
            }
        }

        // Surface stop failures first so their `CollectorRunInfo` rows land
        // in `collectors_info` before the parse outcomes (preserves the
        // pre-refactor ordering for downstream consumers).
        for (collector_id, err_msg) in stop_failures {
            let primary = state
                .primary_categories
                .get(&collector_id)
                .copied()
                .unwrap_or(EventCategory::Custom);
            warnings.push(format!("collector {collector_id} stop failed: {err_msg}"));
            collectors_info.push(CollectorRunInfo {
                id: collector_id,
                status: CollectorStatus::Failed(err_msg),
                samples_collected: 0,
                raw_size_bytes: 0,
                primary_category: primary,
                duration_ns,
            });
        }

        // Collect parse outcomes; we sort by source_idx so the final order
        // matches the original `source_order` (== `raw_results` order from
        // phase 1 reconstruction).
        let mut outcomes: Vec<ParseOutcome> = Vec::new();
        while let Some(joined) = parse_set.join_next().await {
            match joined {
                Ok(o) => outcomes.push(o),
                Err(e) => warnings.push(format!("parser join failure: {e}")),
            }
        }
        outcomes.sort_by_key(|o| *idx_of.get(&o.collector_id).unwrap_or(&u16::MAX));

        for outcome in outcomes {
            let ParseOutcome {
                collector_id,
                samples,
                raw_size,
                parsed,
                clock_samples,
            } = outcome;
            let primary = state
                .primary_categories
                .get(&collector_id)
                .copied()
                .unwrap_or(EventCategory::Custom);
            let source_idx = *idx_of.get(&collector_id).expect("idx populated");

            per_collector_clocks.push(clock_samples);

            match parsed {
                Some(Ok(fragment)) => {
                    let ParsedFragment {
                        mut events,
                        local_names,
                        local_frames,
                        local_stacks,
                    } = fragment;

                    let name_remap: Vec<u32> =
                        local_names.iter().map(|s| final_names.intern(s)).collect();
                    let frame_remap: Vec<u32> = local_frames
                        .into_iter()
                        .map(|f| final_frames.intern_frame(FrameKey::from(f)))
                        .collect();
                    let stack_remap: Vec<u32> = local_stacks
                        .into_iter()
                        .map(|s| {
                            let translated: Vec<u32> =
                                s.into_iter().map(|fid| frame_remap[fid as usize]).collect();
                            final_frames.intern_stack(translated)
                        })
                        .collect();

                    for ev in events.iter_mut() {
                        ev.source_idx = source_idx;
                        remap_event_payload(&mut ev.payload, &name_remap, &stack_remap);
                    }

                    let event_count = events.len();
                    all_events.append(&mut events);

                    collectors_info.push(CollectorRunInfo {
                        id: collector_id,
                        status: CollectorStatus::Used,
                        samples_collected: samples.max(event_count as u64),
                        raw_size_bytes: raw_size,
                        primary_category: primary,
                        duration_ns,
                    });
                }
                Some(Err(e)) => {
                    let msg = format!("parse failed: {e}");
                    warnings.push(format!("collector {collector_id}: {msg}"));
                    collectors_info.push(CollectorRunInfo {
                        id: collector_id,
                        status: CollectorStatus::Failed(msg),
                        samples_collected: 0,
                        raw_size_bytes: raw_size,
                        primary_category: primary,
                        duration_ns,
                    });
                }
                None => {
                    warnings.push(format!(
                        "collector {collector_id}: no parser registered, raw artifacts retained"
                    ));
                    collectors_info.push(CollectorRunInfo {
                        id: collector_id,
                        status: CollectorStatus::Used,
                        samples_collected: samples,
                        raw_size_bytes: raw_size,
                        primary_category: primary,
                        duration_ns,
                    });
                }
            }
        }

        // Append skipped collectors as info rows.
        for (sk, status) in state.skipped.iter().zip(state.skipped_statuses.iter()) {
            collectors_info.push(CollectorRunInfo {
                id: sk.id.clone(),
                status: status.clone(),
                samples_collected: 0,
                raw_size_bytes: 0,
                primary_category: EventCategory::Custom,
                duration_ns: 0,
            });
        }

        all_events.sort_by_key(|e| e.t_start_ns);

        // Build drift report.
        let max_drift = compute_max_drift(&per_collector_clocks);
        let drift_report = DriftReport {
            per_collector: per_collector_clocks,
            max_observed_drift_ns: max_drift,
            exceeded_tolerance: max_drift > DRIFT_TOLERANCE_NS,
            tolerance_ns: DRIFT_TOLERANCE_NS,
        };
        if drift_report.exceeded_tolerance {
            warnings.push(format!(
                "clock drift exceeded tolerance: {} ns > {} ns",
                max_drift, DRIFT_TOLERANCE_NS
            ));
        }

        let (frames_vec, stacks_vec) = final_frames.into_parts();
        let names_vec = final_names.into_vec();

        let collectors_used: Vec<String> = collectors_info
            .iter()
            .filter(|c| matches!(c.status, CollectorStatus::Used))
            .map(|c| c.id.clone())
            .collect();

        let report = ProfileReportV2 {
            schema_version: PROFILE_REPORT_V2_SCHEMA_VERSION,
            session_id: state.session_id.clone(),
            node_id: state.node_id.clone(),
            scope: state.scope.clone(),
            t0_monotonic_ns: 0,
            t0_wallclock_unix_ns: state.t0_wallclock_unix_ns,
            duration_ns,
            collectors: collectors_info,
            events: all_events,
            frames: frames_vec,
            stacks: stacks_vec,
            names: names_vec,
            drift_report,
            warnings: warnings.clone(),
        };

        let scope_value = serde_json::to_value(&state.scope)
            .map_err(|e| SessionError::Merge(format!("scope serialization: {e}")))?;

        let manifest = SessionManifest {
            schema_version: 0, // overwritten by storage
            session_id: state.session_id.clone(),
            label: state.label.clone(),
            node_id: state.node_id.clone(),
            kind: SessionKind::MultiSource,
            started_at: state.started_at_iso.clone(),
            duration_ns,
            scope: scope_value,
            collectors_used,
            collectors_skipped: state.skipped.clone(),
            size_bytes: 0,
            warnings,
        };

        self.storage
            .write_session(&state.node_id, &state.session_id, &manifest, &report)
            .await?;

        match self.storage.enforce_fifo(&state.node_id).await {
            Ok(n) if n > 0 => info!(deleted = n, "FIFO rotation removed old sessions"),
            Ok(_) => {}
            Err(e) => warn!(error = %e, "FIFO enforcement failed"),
        }
        match self
            .storage
            .enforce_size_cap(&state.node_id, &state.session_id)
            .await
        {
            Ok(_) => {}
            Err(e) => warn!(error = %e, "size cap enforcement failed"),
        }

        Ok(report)
    }

    /// Hard abort: drop all running collectors and remove the session directory.
    pub async fn abort(self: Arc<Self>, handle: SessionHandle) -> Result<(), SessionError> {
        let state = {
            let mut guard = self.active.lock().await;
            match guard.take() {
                Some(s) if s.epoch == handle.epoch => s,
                Some(other) => {
                    *guard = Some(other);
                    return Err(SessionError::StaleHandle);
                }
                None => return Err(SessionError::StaleHandle),
            }
        };

        if let Some(mut wd) = state.watchdog {
            if let Some(tx) = wd.cancel_tx.take() {
                let _ = tx.send(());
            }
            wd.handle.abort();
        }

        for (_id, h) in state.running {
            // abort is sync. Run on blocking pool to avoid blocking the runtime thread.
            let _ = tokio::task::spawn_blocking(move || h.abort()).await;
        }

        self.storage
            .delete_session(&state.node_id, &state.session_id)
            .await?;
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

/// Replace `name_id` / `stack_id` references inside an `EventPayload` using
/// the local-to-final remap tables. Only payload variants that index into the
/// side tables are touched.
fn remap_event_payload(payload: &mut EventPayload, name_remap: &[u32], stack_remap: &[u32]) {
    match payload {
        EventPayload::CpuSample { stack_id, .. } => {
            if let Some(new_id) = stack_remap.get(*stack_id as usize) {
                *stack_id = *new_id;
            }
        }
        EventPayload::GpuKernel { name_id, .. }
        | EventPayload::GpuApiCall { name_id, .. }
        | EventPayload::NvtxRange { name_id, .. }
        | EventPayload::Custom { name_id, .. } => {
            if let Some(new_id) = name_remap.get(*name_id as usize) {
                *name_id = *new_id;
            }
        }
        EventPayload::DiskIoBurst { device_name_id, .. } => {
            if let Some(new_id) = name_remap.get(*device_name_id as usize) {
                *device_name_id = *new_id;
            }
        }
        EventPayload::NetworkSample { iface_name_id, .. } => {
            if let Some(new_id) = name_remap.get(*iface_name_id as usize) {
                *iface_name_id = *new_id;
            }
        }
        _ => {}
    }
}

/// Compute the maximum residual between observed `(local, monotonic_session)`
/// pairs and a per-collector linear regression through them. Returns 0 if no
/// collector contributed at least two samples.
fn compute_max_drift(per_collector: &[ClockSamples]) -> u64 {
    let mut max_drift: u64 = 0;
    for cs in per_collector {
        if cs.pairs.len() < 2 {
            continue;
        }
        let n = cs.pairs.len() as f64;
        let sum_x: f64 = cs.pairs.iter().map(|(x, _)| *x as f64).sum();
        let sum_y: f64 = cs.pairs.iter().map(|(_, y)| *y as f64).sum();
        let mean_x = sum_x / n;
        let mean_y = sum_y / n;

        let mut num = 0.0f64;
        let mut den = 0.0f64;
        for &(x, y) in cs.pairs.iter() {
            let dx = x as f64 - mean_x;
            let dy = y as f64 - mean_y;
            num += dx * dy;
            den += dx * dx;
        }
        let slope = if den > 0.0 { num / den } else { 0.0 };
        let intercept = mean_y - slope * mean_x;

        for &(x, y) in cs.pairs.iter() {
            let predicted = slope * (x as f64) + intercept;
            let resid = (y as f64 - predicted).abs();
            let resid_u64 = if resid.is_finite() && resid >= 0.0 {
                resid as u64
            } else {
                0
            };
            if resid_u64 > max_drift {
                max_drift = resid_u64;
            }
        }
    }
    max_drift
}

/// Synchronous directory size walk used inside `stop` (raw dirs are small,
/// avoids needing async recursion through the storage helper for this path).
fn compute_dir_size_blocking(path: std::path::PathBuf) -> std::io::Result<u64> {
    let mut stack = vec![path];
    let mut total: u64 = 0;
    while let Some(d) = stack.pop() {
        let rd = match std::fs::read_dir(&d) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in rd {
            let entry = entry?;
            let md = std::fs::symlink_metadata(entry.path())?;
            let ft = md.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                total = total.saturating_add(md.len());
            }
        }
    }
    Ok(total)
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------
