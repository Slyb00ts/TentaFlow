//! The per-node SLA evaluator: every 30 s it reads the stats of each governed
//! service, judges them against the policy over a 5-minute window, keeps the
//! breaches in `sla_breaches` and writes a sample per minute to `sla_samples`
//! (plan TB-03 section 3.5, decisions Q8, Q9 and Q13).
//!
//! # Windowing
//!
//! A gate's counters and its latency histogram are cumulative, so the evaluator
//! keeps its own short history: one snapshot per tick (counters, histogram and
//! the call-window peak) for the last [`EVAL_WINDOW`] plus the one snapshot
//! that serves as the baseline. The window's counts and its p95 are the
//! difference between the newest snapshot and that baseline. The gate's
//! admission path is untouched; a call that starts costs one CAS and, only when
//! it sets a new window peak, one `fetch_max`.
//!
//! A gate that was BORN during the evaluator's life is baselined at zero: all
//! it counted is news. A gate that was already running when the evaluator first
//! saw it (a draining gate that came back, an evaluator that started late) is
//! baselined at its current stats, so its lifetime totals do not land in the
//! first window, the rejection audit or the first sample. The state of a
//! service is kept for as long as its gate is alive, also while the service is
//! unassigned and the gate drains, so a reassignment carries on instead of
//! starting over; it is reset when the gate is replaced or the organization of
//! the assignment changes.
//!
//! # Clocks
//!
//! Durations and ordering (the window, saturation, the audit window, the
//! housekeeping interval) use a monotonic clock, so a step of the wall clock
//! cannot stretch or collapse them. The wall clock only stamps what is stored
//! (`raised_at_ms`, `resolved_at_ms`, the sample's minute) and decides where a
//! minute sample falls; a wall clock that steps back only re-synchronizes the
//! sampler, it writes nothing twice.
//!
//! # What is judged
//!
//! * `latency`: the estimated p95 of the window is above `latency_p95_ms`. The
//!   estimate places the quantile inside its histogram bucket
//!   ([`HistogramSnapshot::estimate_percentile_ms`]), so 210 ms calls do not
//!   read as 300 ms against a 250 ms threshold. It stays an estimate, and a
//!   threshold above the histogram's last bound (one hour) fires only when the
//!   slow calls average above it.
//! * `errors`: errors are at least `error_rate_pct` of the calls that finished
//!   in the window.
//! * `timeouts`: at least one call timed out in the window.
//! * `calls_warn` / `calls_limit`: the highest number of calls that STARTED in
//!   one call window during the evaluation window reached `warn_at_pct` of the
//!   limit / the limit itself. This is read from the window's own count, never
//!   from refusals, because the bus waits for a free call instead of being
//!   refused (a throttled bus flow must still raise them), and a permit a bus
//!   reactor only reserved and gave back is not a call. The peak, not the live
//!   count, is judged: a 1-second window has rolled over many times since the
//!   last tick. A peak counts only against the limit it was measured under: when
//!   the limit changes, the older peaks are ignored.
//! * `concurrency_saturated`: running calls equal `max_concurrency` at every
//!   tick for at least [`SATURATION_AFTER`]. Reserved bus slots do not count.
//!   This is sampled, not continuous: a slot that frees and is retaken between
//!   two ticks is not seen. The first tick that sees a free slot forgets the run.
//!
//! The thresholds come from the policies as loaded at the start of the round,
//! the limits from the gate's own configuration. After a policy edit the two can
//! disagree for one tick, until the registry has reloaded.
//!
//! # Resolution rule
//!
//! A breach is resolved on the first evaluation on which its condition no longer
//! holds. There is no separate hysteresis: for the window-based kinds the
//! 5-minute window is the hysteresis, because the slow calls, the errors and
//! the usage peak stay inside it for five minutes after they happened, so a
//! condition clears only after five clean minutes. Saturation clears on the
//! first tick that sees a free slot. A breach also resolves when its policy or
//! its assignment is gone, or the policy no longer defines the threshold.
//!
//! # Minute samples
//!
//! A sample is written on the first tick of a new wall-clock minute and is
//! stamped with the minute that just ended. It holds what the gate counted since
//! the previous sample, so with 30 s ticks its coverage is that minute give or
//! take one tick. The first tick of a service writes nothing: its sample comes a
//! minute later.
//!
//! # Audit
//!
//! `sla.calls.rejected`, `sla.concurrency.rejected`, `sla.breach.raised` and
//! `sla.breach.resolved` go through a window like the bus's `AuditWindows`: the
//! first occurrence per (org, action, subject) in a 60 s window is written at
//! once, the rest are counted and written as one `count=N` row when the window
//! ends. The subject is the service for rejections and the breach (its dedupe
//! key) for raised and resolved, so a folded row still says what it is about.
//! Rejections are counted from the gate's counters, so the refusal path itself
//! does no I/O. Every row carries the organization of the policy.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use parking_lot::Mutex;
use tracing::{debug, warn};

use super::breach::{self, Breach, BreachKind, CallCounts, Candidate, RaiseOutcome, Sample};
use super::gate::ServiceGate;
use super::gate::{system_clock, Clock, GateStats, HistogramSnapshot, LatencyHistogram};
use super::policy::SLA_TARGET_FLOW;
use super::registry::SlaRegistry;
use super::repository::{self, ActiveAssignment};
use crate::db::DbPool;

/// How often the evaluator runs.
pub const TICK: Duration = Duration::from_secs(30);

/// The window the thresholds are judged over (decision Q8).
pub const EVAL_WINDOW: Duration = Duration::from_secs(5 * 60);

/// How long every slot must stay taken before `concurrency_saturated` opens.
pub const SATURATION_AFTER: Duration = Duration::from_secs(60);

/// Minute samples are kept this long (decision Q13).
pub const SAMPLE_RETENTION: Duration = Duration::from_secs(7 * 24 * 3600);

/// Resolved breaches are kept this long (decision Q13).
pub const BREACH_RETENTION: Duration = Duration::from_secs(90 * 24 * 3600);

/// Window of the audit rows, as for `bus.quota.exceeded`.
pub const AUDIT_WINDOW: Duration = Duration::from_secs(60);

/// How long the shutdown path waits for the evaluator's final flush.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

const MINUTE_MS: u64 = 60_000;

const ACTION_CALLS_REJECTED: &str = "sla.calls.rejected";
const ACTION_CONCURRENCY_REJECTED: &str = "sla.concurrency.rejected";
const ACTION_BREACH_RAISED: &str = "sla.breach.raised";
const ACTION_BREACH_RESOLVED: &str = "sla.breach.resolved";

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Milliseconds on a clock that never steps: from the first time it is read.
pub fn monotonic_clock() -> Clock {
    let origin = Instant::now();
    Arc::new(move || ms(origin.elapsed()))
}

/// What the evaluator saw of a service over its last window; the protocol layer
/// shows it next to the live gate stats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSummary {
    /// Wall-clock time the window was evaluated.
    pub at_ms: u64,
    /// How much time the window really covers: shorter than [`EVAL_WINDOW`]
    /// while the service has been watched for less.
    pub span_ms: u64,
    /// Calls that ran to a result (ok, error or timeout).
    pub finished: u64,
    pub errors: u64,
    pub timeouts: u64,
    pub rejected_calls: u64,
    pub rejected_concurrency: u64,
    /// Estimated p95 of the window (see the module docs); `None` without
    /// finished calls.
    pub p95_ms: Option<f64>,
    /// `None` without finished calls.
    pub error_rate_pct: Option<f64>,
}

/// What the stored minute samples of one service account for: the gate's
/// refusal totals at the last flush, and the stamp of the last sample written
/// (or, before one is, of the minute the service was first seen). A reader that
/// counts samples up to `watermark_ms` and the gate's totals beyond `calls` /
/// `concurrency` counts every refusal once, even while a flush runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flushed {
    pub calls: u64,
    pub concurrency: u64,
    pub watermark_ms: i64,
}

/// The latest [`WindowSummary`] of every governed service of this node.
#[derive(Debug, Default)]
pub struct WindowViews {
    views: DashMap<String, WindowSummary>,
    /// Per service, what the stored minute samples already account for.
    flushed: DashMap<String, Flushed>,
}

impl WindowViews {
    /// The views the node's evaluator publishes and the protocol layer reads.
    pub fn global() -> Arc<WindowViews> {
        static VIEWS: OnceLock<Arc<WindowViews>> = OnceLock::new();
        VIEWS.get_or_init(Arc::default).clone()
    }

    pub fn get(&self, target_id: &str) -> Option<WindowSummary> {
        self.views.get(target_id).map(|entry| *entry.value())
    }

    fn set(&self, target_id: &str, summary: WindowSummary) {
        self.views.insert(target_id.to_string(), summary);
    }

    /// A copy of every service's flush state, taken before the samples are
    /// read.
    pub fn flushed_snapshot(&self) -> HashMap<String, Flushed> {
        self.flushed
            .iter()
            .map(|entry| (entry.key().clone(), *entry.value()))
            .collect()
    }

    fn set_flushed(&self, target_id: &str, base: &Snapshot, watermark_ms: i64) {
        let mut entry = self
            .flushed
            .entry(target_id.to_string())
            .or_insert(Flushed {
                calls: 0,
                concurrency: 0,
                watermark_ms,
            });
        // A wall clock that stepped back must not lower the watermark.
        entry.watermark_ms = entry.watermark_ms.max(watermark_ms);
        entry.calls = base.rejected_calls;
        entry.concurrency = base.rejected_concurrency;
    }

    fn retain(&self, keep: &HashSet<String>) {
        self.views.retain(|target, _| keep.contains(target));
        self.flushed.retain(|target, _| keep.contains(target));
    }
}

/// The cumulative part of [`GateStats`] the windows are cut from.
#[derive(Clone, Copy)]
struct Snapshot {
    ok: u64,
    errors: u64,
    timeouts: u64,
    accepted: u64,
    rejected_calls: u64,
    rejected_concurrency: u64,
    latency: HistogramSnapshot,
}

impl Snapshot {
    fn zero() -> Self {
        Self {
            ok: 0,
            errors: 0,
            timeouts: 0,
            accepted: 0,
            rejected_calls: 0,
            rejected_concurrency: 0,
            latency: LatencyHistogram::default().snapshot(),
        }
    }

    fn of(stats: &GateStats) -> Self {
        Self {
            ok: stats.ok,
            errors: stats.errors,
            timeouts: stats.timeouts,
            accepted: stats.accepted,
            rejected_calls: stats.rejected_calls,
            rejected_concurrency: stats.rejected_concurrency,
            latency: stats.latency,
        }
    }
}

/// What happened between two snapshots. A counter that went down (a call that
/// was admitted and then given back) reads as no change.
struct Delta {
    finished: u64,
    errors: u64,
    timeouts: u64,
    accepted: u64,
    rejected_calls: u64,
    rejected_concurrency: u64,
    p95_ms: Option<f64>,
}

impl Delta {
    fn between(newer: &Snapshot, older: &Snapshot) -> Self {
        let up = |n: u64, o: u64| n.saturating_sub(o);
        let errors = up(newer.errors, older.errors);
        let timeouts = up(newer.timeouts, older.timeouts);
        Self {
            finished: up(newer.ok, older.ok) + errors + timeouts,
            errors,
            timeouts,
            accepted: up(newer.accepted, older.accepted),
            rejected_calls: up(newer.rejected_calls, older.rejected_calls),
            rejected_concurrency: up(newer.rejected_concurrency, older.rejected_concurrency),
            p95_ms: newer.latency.since(&older.latency).estimate_p95_ms(),
        }
    }

    fn error_rate_pct(&self) -> Option<f64> {
        (self.finished > 0).then(|| self.errors as f64 * 100.0 / self.finished as f64)
    }
}

struct Entry {
    /// Monotonic.
    at_ms: u64,
    snapshot: Snapshot,
    /// Highest number of calls that started in one call window between the
    /// previous entry and this one.
    window_peak: u32,
    /// The call limit `window_peak` was measured under.
    call_limit: Option<(u32, u32)>,
}

struct TargetState {
    gate: Weak<ServiceGate>,
    org_id: String,
    history: VecDeque<Entry>,
    /// Monotonic.
    saturated_since_ms: Option<u64>,
    /// The snapshot the next minute sample is the difference to.
    sample_base: Snapshot,
    /// Wall-clock minute of the last sample (or of the first sighting).
    last_sample_minute: Option<u64>,
    /// Most calls running that any tick saw since the last sample.
    in_flight_peak: u64,
}

impl TargetState {
    fn new(gate: &Arc<ServiceGate>, org_id: &str, now: Now, baseline: Snapshot) -> Self {
        Self {
            gate: Arc::downgrade(gate),
            org_id: org_id.to_string(),
            history: VecDeque::from([Entry {
                at_ms: now.mono,
                snapshot: baseline,
                window_peak: 0,
                call_limit: None,
            }]),
            saturated_since_ms: None,
            sample_base: baseline,
            last_sample_minute: Some(now.wall / MINUTE_MS),
            in_flight_peak: 0,
        }
    }
}

/// One reading of both clocks.
#[derive(Clone, Copy)]
struct Now {
    wall: u64,
    mono: u64,
}

/// Counts occurrences of an audit action within a window: the first one in a
/// window is to be written at once, the rest are folded into the next row. Same
/// behavior as the bus's `AuditWindows`, with an injected monotonic clock.
struct WindowedAudit {
    window_ms: u64,
    buckets: HashMap<(String, &'static str, String), AuditBucket>,
}

struct AuditBucket {
    window_start_ms: u64,
    suppressed: u32,
    resource: String,
}

struct AuditFlush {
    org_id: String,
    action: &'static str,
    subject: String,
    resource: String,
    count: u32,
}

impl WindowedAudit {
    fn new(window: Duration) -> Self {
        Self {
            window_ms: ms(window),
            buckets: HashMap::new(),
        }
    }

    /// `Some(count)` when this occurrence must be written now; `count` is how
    /// many occurrences the row stands for.
    fn record(
        &mut self,
        now_ms: u64,
        org_id: &str,
        action: &'static str,
        subject: &str,
        resource: &str,
        occurrences: u32,
    ) -> Option<u32> {
        let key = (org_id.to_string(), action, subject.to_string());
        let Some(bucket) = self.buckets.get_mut(&key) else {
            self.buckets.insert(
                key,
                AuditBucket {
                    window_start_ms: now_ms,
                    suppressed: 0,
                    resource: resource.to_string(),
                },
            );
            return Some(occurrences);
        };
        if now_ms.saturating_sub(bucket.window_start_ms) >= self.window_ms {
            let carried = bucket.suppressed.saturating_add(occurrences);
            bucket.window_start_ms = now_ms;
            bucket.suppressed = 0;
            Some(carried)
        } else {
            bucket.suppressed = bucket.suppressed.saturating_add(occurrences);
            None
        }
    }

    /// Takes the buckets whose window has ended (all of them with `force`);
    /// those that suppressed something become one row each.
    fn drain(&mut self, now_ms: u64, force: bool) -> Vec<AuditFlush> {
        let window_ms = self.window_ms;
        let mut flushed = Vec::new();
        self.buckets.retain(|(org_id, action, subject), bucket| {
            if !force && now_ms.saturating_sub(bucket.window_start_ms) < window_ms {
                return true;
            }
            if bucket.suppressed > 0 {
                flushed.push(AuditFlush {
                    org_id: org_id.clone(),
                    action: *action,
                    subject: subject.clone(),
                    resource: std::mem::take(&mut bucket.resource),
                    count: bucket.suppressed,
                });
            }
            false
        });
        flushed
    }
}

pub struct Evaluator {
    node_id: String,
    /// Wall clock, milliseconds since the Unix epoch: stamps and minute boundaries.
    wall: Clock,
    /// Monotonic milliseconds: every duration.
    mono: Clock,
    views: Arc<WindowViews>,
    targets: HashMap<String, TargetState>,
    audit: WindowedAudit,
    last_housekeeping_ms: Option<u64>,
    /// A gate built after this was born during the evaluator's life.
    started: Instant,
}

impl Evaluator {
    pub fn new(
        node_id: impl Into<String>,
        wall: Clock,
        mono: Clock,
        views: Arc<WindowViews>,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            wall,
            mono,
            views,
            targets: HashMap::new(),
            audit: WindowedAudit::new(AUDIT_WINDOW),
            last_housekeeping_ms: None,
            started: Instant::now(),
        }
    }

    fn now(&self) -> Now {
        Now {
            wall: (self.wall)(),
            mono: (self.mono)(),
        }
    }

    /// One evaluation round. Never fails: a storage error is logged and the
    /// round carries on with what it can still do. In particular, when the
    /// policies cannot be read nothing is resolved, because "could not look" is
    /// not "the condition cleared".
    pub fn tick(&mut self, pool: &DbPool, registry: &SlaRegistry) {
        let now = self.now();
        // The registry reloads lazily on admission; a policy assigned to a flow
        // nobody calls yet must still get a gate, so the evaluator asks too.
        let _ = registry.refresh_if_stale(pool);
        let active: Vec<ActiveAssignment> = match repository::load_active(pool) {
            Ok(active) => active
                .into_iter()
                .filter(|a| a.target_kind == SLA_TARGET_FLOW)
                .collect(),
            Err(e) => {
                warn!(error = %e, "SLA evaluator: policies could not be read, skipping the round");
                return;
            }
        };
        self.flush_audit(pool, now.mono, false);

        let mut evaluated: HashSet<String> = HashSet::new();
        let mut holding: HashSet<String> = HashSet::new();
        let assigned: HashSet<String> = active.iter().map(|a| a.target_id.clone()).collect();

        for assignment in &active {
            let Some(gate) = registry.gate(&assignment.target_id) else {
                continue;
            };
            evaluated.insert(assignment.target_id.clone());
            let candidates = self.observe(pool, assignment, &gate, now);
            for candidate in candidates {
                holding.insert(breach::dedupe_key(
                    &candidate.org_id,
                    &candidate.target_id,
                    candidate.kind,
                ));
                self.raise(pool, &candidate, now);
            }
        }

        self.resolve_cleared(pool, &assigned, &evaluated, &holding, now);
        // A service that lost its assignment keeps its state while its gate
        // still drains: if it comes back it is the same gate and the same
        // counters.
        self.targets
            .retain(|target, state| assigned.contains(target) || state.gate.strong_count() > 0);
        self.views.retain(&assigned);
        self.housekeeping(pool, now);
    }

    /// Writes the audit rows still pending, for a clean shutdown.
    pub fn flush_pending_audit(&mut self, pool: &DbPool) {
        let now = self.now();
        self.flush_audit(pool, now.mono, true);
    }

    /// Updates the history of one service and returns the conditions that hold.
    fn observe(
        &mut self,
        pool: &DbPool,
        assignment: &ActiveAssignment,
        gate: &Arc<ServiceGate>,
        now: Now,
    ) -> Vec<Candidate> {
        let stats = gate.stats();
        let limits = gate.config().limits;
        let snapshot = Snapshot::of(&stats);

        let same_gate = self
            .targets
            .get(&assignment.target_id)
            .is_some_and(|state| Weak::ptr_eq(&state.gate, &Arc::downgrade(gate)));
        let same_org = self
            .targets
            .get(&assignment.target_id)
            .is_some_and(|state| state.org_id == assignment.org_id);
        if !(same_gate && same_org) {
            // All a gate counted is news only if it is a new gate: one that
            // was built during this evaluator's life and that no state of ours
            // describes yet. Otherwise (an older gate, or the same gate under a
            // new organization) the history starts at what it has counted.
            let baseline = if !same_gate && gate.created() >= self.started {
                Snapshot::zero()
            } else {
                snapshot
            };
            self.targets.insert(
                assignment.target_id.clone(),
                TargetState::new(gate, &assignment.org_id, now, baseline),
            );
        }
        let state = self
            .targets
            .get_mut(&assignment.target_id)
            .expect("the state was just inserted");

        // A state that was not ticked for a while (its service was unassigned
        // and came back on a draining gate, or a round stalled) must not carry
        // a saturation run or lifetime totals across the gap: it starts over
        // at what the gate counts now, keeping the same gate.
        let gap = ms(TICK) * 3 / 2;
        if state
            .history
            .back()
            .is_some_and(|last| now.mono.saturating_sub(last.at_ms) > gap)
        {
            state.saturated_since_ms = None;
            state.history = VecDeque::from([Entry {
                at_ms: now.mono,
                snapshot,
                window_peak: 0,
                call_limit: None,
            }]);
            state.sample_base = snapshot;
            state.in_flight_peak = 0;
        }

        let since_previous = state
            .history
            .back()
            .map(|previous| Delta::between(&snapshot, &previous.snapshot))
            .expect("history is never empty");

        state.history.push_back(Entry {
            at_ms: now.mono,
            snapshot,
            window_peak: gate.take_window_peak(),
            call_limit: limits.call_limit,
        });
        let window_ms = ms(EVAL_WINDOW);
        while state.history.len() > 1
            && state.history[1].at_ms <= now.mono.saturating_sub(window_ms)
        {
            state.history.pop_front();
        }
        state.in_flight_peak = state.in_flight_peak.max(stats.running);

        state.saturated_since_ms = match limits.max_concurrency {
            Some(max) if stats.running >= u64::from(max) => {
                Some(state.saturated_since_ms.unwrap_or(now.mono))
            }
            _ => None,
        };

        let baseline = state.history.front().expect("history is never empty");
        let window = Delta::between(&snapshot, &baseline.snapshot);
        let call_peak = state
            .history
            .iter()
            .skip(1)
            .filter(|entry| entry.call_limit == limits.call_limit)
            .map(|entry| entry.window_peak)
            .max()
            .unwrap_or(0);
        self.views.set(
            &assignment.target_id,
            WindowSummary {
                at_ms: now.wall,
                span_ms: now.mono.saturating_sub(baseline.at_ms),
                finished: window.finished,
                errors: window.errors,
                timeouts: window.timeouts,
                rejected_calls: window.rejected_calls,
                rejected_concurrency: window.rejected_concurrency,
                p95_ms: window.p95_ms,
                error_rate_pct: window.error_rate_pct(),
            },
        );

        let mut candidates = Vec::new();
        let candidate = |kind: BreachKind, threshold: f64, value: f64| Candidate {
            org_id: assignment.org_id.clone(),
            target_id: assignment.target_id.clone(),
            policy_id: assignment.policy_id.clone(),
            kind,
            threshold,
            value,
            calls: None,
        };
        let spec = &assignment.spec;
        if let (Some(threshold), Some(p95)) = (spec.latency_p95_ms, window.p95_ms) {
            if p95 > f64::from(threshold) {
                candidates.push(candidate(BreachKind::Latency, f64::from(threshold), p95));
            }
        }
        if let (Some(threshold), Some(rate)) = (spec.error_rate_pct, window.error_rate_pct()) {
            if rate >= f64::from(threshold) {
                candidates.push(candidate(BreachKind::Errors, f64::from(threshold), rate));
            }
        }
        if window.timeouts > 0 {
            candidates.push(candidate(BreachKind::Timeouts, 0.0, window.timeouts as f64));
        }
        if let Some((limit, _)) = limits.call_limit {
            let used_pct = f64::from(call_peak) * 100.0 / f64::from(limit);
            let counts = Some(CallCounts {
                limit: u64::from(limit),
                calls: u64::from(call_peak),
            });
            if let Some(warn_at) = spec.warn_at_pct {
                if used_pct >= f64::from(warn_at) {
                    candidates.push(Candidate {
                        calls: counts,
                        ..candidate(BreachKind::CallsWarn, f64::from(warn_at), used_pct)
                    });
                }
            }
            if call_peak >= limit {
                candidates.push(Candidate {
                    calls: counts,
                    ..candidate(
                        BreachKind::CallsLimit,
                        f64::from(limit),
                        f64::from(call_peak),
                    )
                });
            }
        }
        if let (Some(max), Some(since)) = (limits.max_concurrency, state.saturated_since_ms) {
            if now.mono.saturating_sub(since) >= ms(SATURATION_AFTER) {
                candidates.push(candidate(
                    BreachKind::ConcurrencySaturated,
                    f64::from(max),
                    stats.running as f64,
                ));
            }
        }

        self.audit_rejections(pool, assignment, &since_previous, now);
        self.write_minute_sample(pool, assignment, &snapshot, now);
        if let Some(state) = self.targets.get(&assignment.target_id) {
            // The sample just written is stamped one minute before the sample
            // minute, so that stamp is the last one the base accounts for.
            let watermark_ms = state.last_sample_minute.map_or(i64::MIN, |minute| {
                i64::try_from(minute.saturating_sub(1) * MINUTE_MS).unwrap_or(i64::MAX)
            });
            self.views
                .set_flushed(&assignment.target_id, &state.sample_base, watermark_ms);
        }
        candidates
    }

    fn audit_rejections(
        &mut self,
        pool: &DbPool,
        assignment: &ActiveAssignment,
        delta: &Delta,
        now: Now,
    ) {
        for (action, count) in [
            (ACTION_CALLS_REJECTED, delta.rejected_calls),
            (ACTION_CONCURRENCY_REJECTED, delta.rejected_concurrency),
        ] {
            if count == 0 {
                continue;
            }
            let occurrences = u32::try_from(count).unwrap_or(u32::MAX);
            self.audit_event(
                pool,
                now,
                &assignment.org_id,
                action,
                &assignment.target_id,
                &assignment.target_id,
                occurrences,
                "warning",
                &format!("policy_id={}", assignment.policy_id),
            );
        }
    }

    /// On the first tick of a new wall-clock minute: the sample of the minute
    /// that just ended (see the module docs).
    fn write_minute_sample(
        &mut self,
        pool: &DbPool,
        assignment: &ActiveAssignment,
        snapshot: &Snapshot,
        now: Now,
    ) {
        let minute = now.wall / MINUTE_MS;
        let Some(state) = self.targets.get_mut(&assignment.target_id) else {
            return;
        };
        match state.last_sample_minute {
            Some(last) if minute == last => return,
            Some(last) if minute < last => {
                // The wall clock stepped back: wait for it to catch up.
                state.last_sample_minute = Some(minute);
                return;
            }
            _ => {}
        }
        let delta = Delta::between(snapshot, &state.sample_base);
        let sample = Sample {
            org_id: assignment.org_id.clone(),
            target_id: assignment.target_id.clone(),
            sampled_at_ms: i64::try_from((minute - 1) * MINUTE_MS).unwrap_or(i64::MAX),
            accepted: delta.accepted,
            rejected_concurrency: delta.rejected_concurrency,
            rejected_calls: delta.rejected_calls,
            timeouts: delta.timeouts,
            errors: delta.errors,
            in_flight_peak: state.in_flight_peak,
            p95_ms: delta.p95_ms.map(|p95| p95.round() as u64),
        };
        match breach::write_sample(pool, &sample) {
            Ok(()) => {
                state.sample_base = *snapshot;
                state.last_sample_minute = Some(minute);
                state.in_flight_peak = 0;
            }
            // The base stays, so the next tick's sample covers this minute too.
            Err(e) => {
                warn!(error = %e, target_id = %assignment.target_id, "SLA sample not written")
            }
        }
    }

    fn raise(&mut self, pool: &DbPool, candidate: &Candidate, now: Now) {
        let at = i64::try_from(now.wall).unwrap_or(i64::MAX);
        match breach::raise_or_refresh(pool, candidate, &self.node_id, at) {
            Ok(RaiseOutcome::Raised(breach)) => {
                self.audit_event(
                    pool,
                    now,
                    &breach.org_id,
                    ACTION_BREACH_RAISED,
                    &breach.dedupe_key(),
                    &breach.target_id,
                    1,
                    "warning",
                    &breach_details(&breach),
                );
            }
            Ok(RaiseOutcome::Refreshed | RaiseOutcome::Unchanged) => {}
            Err(e) => warn!(
                error = %e,
                target_id = %candidate.target_id,
                kind = candidate.kind.as_str(),
                "SLA breach not recorded"
            ),
        }
    }

    /// Resolves every open breach whose condition did not hold this round: its
    /// service was evaluated (or is no longer assigned at all) and its key is
    /// not among those holding. A service that is assigned but had no gate to
    /// read keeps its breaches, nothing was observed about it.
    fn resolve_cleared(
        &mut self,
        pool: &DbPool,
        assigned: &HashSet<String>,
        evaluated: &HashSet<String>,
        holding: &HashSet<String>,
        now: Now,
    ) {
        let open = match breach::open_breaches(pool) {
            Ok(open) => open,
            Err(e) => {
                warn!(error = %e, "SLA evaluator: open breaches could not be read");
                return;
            }
        };
        let at = i64::try_from(now.wall).unwrap_or(i64::MAX);
        for breach in open {
            let judged =
                evaluated.contains(&breach.target_id) || !assigned.contains(&breach.target_id);
            if !judged || holding.contains(&breach.dedupe_key()) {
                continue;
            }
            match breach::resolve(pool, &breach.id, at) {
                Ok(true) => self.audit_event(
                    pool,
                    now,
                    &breach.org_id,
                    ACTION_BREACH_RESOLVED,
                    &breach.dedupe_key(),
                    &breach.target_id,
                    1,
                    "info",
                    &breach_details(&breach),
                ),
                Ok(false) => {}
                Err(e) => warn!(error = %e, breach_id = %breach.id, "SLA breach not resolved"),
            }
        }
    }

    /// Once a minute: drops what is past its retention.
    fn housekeeping(&mut self, pool: &DbPool, now: Now) {
        if self
            .last_housekeeping_ms
            .is_some_and(|last| now.mono.saturating_sub(last) < MINUTE_MS)
        {
            return;
        }
        self.last_housekeeping_ms = Some(now.mono);
        let before = |retention: Duration| {
            i64::try_from(now.wall.saturating_sub(ms(retention))).unwrap_or(i64::MAX)
        };
        match breach::prune(pool, before(SAMPLE_RETENTION), before(BREACH_RETENTION)) {
            Ok(pruned) if pruned != breach::Pruned::default() => {
                debug!(
                    samples = pruned.samples,
                    breaches = pruned.breaches,
                    "SLA history pruned"
                );
            }
            Ok(_) => {}
            Err(e) => warn!(error = %e, "SLA history could not be pruned"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn audit_event(
        &mut self,
        pool: &DbPool,
        now: Now,
        org_id: &str,
        action: &'static str,
        subject: &str,
        target_id: &str,
        occurrences: u32,
        severity: &str,
        details: &str,
    ) {
        if let Some(count) =
            self.audit
                .record(now.mono, org_id, action, subject, target_id, occurrences)
        {
            self.write_audit(pool, org_id, action, target_id, severity, details, count);
        }
    }

    fn flush_audit(&mut self, pool: &DbPool, now_mono: u64, force: bool) {
        for flush in self.audit.drain(now_mono, force) {
            let severity = if flush.action == ACTION_BREACH_RESOLVED {
                "info"
            } else {
                "warning"
            };
            self.write_audit(
                pool,
                &flush.org_id,
                flush.action,
                &flush.resource,
                severity,
                &format!("subject={}", flush.subject),
                flush.count,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_audit(
        &self,
        pool: &DbPool,
        org_id: &str,
        action: &str,
        target_id: &str,
        severity: &str,
        details: &str,
        count: u32,
    ) {
        let details = if details.is_empty() {
            format!("org_id={org_id} count={count}")
        } else {
            format!("org_id={org_id} {details} count={count}")
        };
        if let Err(e) = crate::db::repository::log_audit_full(
            pool,
            None,
            None,
            action,
            Some(SLA_TARGET_FLOW),
            Some(target_id),
            Some(&details),
            severity,
            "A",
            None,
            Some(org_id),
            None,
            Some(&self.node_id),
        ) {
            warn!(error = %e, action, "SLA audit row not written");
        }
    }
}

fn breach_details(breach: &Breach) -> String {
    format!(
        "kind={} policy_id={} threshold={} peak={}",
        breach.kind.as_str(),
        breach.policy_id,
        breach.threshold,
        breach.peak_value
    )
}

/// Starts the node's evaluator. It runs every [`TICK`] until `shutdown` turns
/// `true` (or its sender is dropped), then writes the audit rows still pending.
/// The caller keeps the handle and awaits it (bounded by [`SHUTDOWN_GRACE`])
/// before the database is closed, so that final flush is not lost. The rounds
/// run on the blocking pool: they read and write SQLite.
pub fn spawn(
    pool: DbPool,
    node_id: String,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let evaluator = Evaluator::new(
        node_id,
        system_clock(),
        monotonic_clock(),
        WindowViews::global(),
    );
    run(evaluator, pool, shutdown)
}

fn run(
    evaluator: Evaluator,
    pool: DbPool,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let evaluator = Arc::new(Mutex::new(evaluator));
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(TICK);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                _ = interval.tick() => {
                    let (evaluator, pool) = (evaluator.clone(), pool.clone());
                    let round = tokio::task::spawn_blocking(move || {
                        evaluator.lock().tick(&pool, super::global());
                    });
                    if let Err(e) = round.await {
                        warn!(error = %e, "SLA evaluator round panicked");
                    }
                }
            }
        }
        let _ =
            tokio::task::spawn_blocking(move || evaluator.lock().flush_pending_audit(&pool)).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    
    use crate::sla::gate::{AdmitOrigin, Outcome};
    use crate::sla::policy::SlaPolicySpec;
    use crate::sla::repository::{assign, create_policy, test_pool};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Minute-aligned, so a sample's stamp is the clock itself.
    const T0: u64 = 1_700_000_040_000;
    const SECOND: u64 = 1_000;

    struct Fixture {
        pool: DbPool,
        registry: SlaRegistry,
        evaluator: Evaluator,
        views: Arc<WindowViews>,
    }

    impl Fixture {
        fn new() -> Self {
            let clock = Arc::new(AtomicU64::new(T0));
            let reading = clock.clone();
            let shared: Clock = Arc::new(move || reading.load(Ordering::SeqCst));
            // The monotonic clock starts elsewhere on purpose: nothing may
            // depend on it being the wall clock.
            let mono = Arc::new(AtomicU64::new(5_000));
            let mono_reading = mono.clone();
            let mono_shared: Clock = Arc::new(move || mono_reading.load(Ordering::SeqCst));
            let views = Arc::new(WindowViews::default());
            Self {
                pool: test_pool(),
                registry: SlaRegistry::with_clock(shared.clone()),
                evaluator: Evaluator::new("node-1", shared, mono_shared, views.clone()),
                views,
            }
        }

        /// A policy of `org` assigned to `flow`.
        fn govern(&self, org: &str, flow: &str, spec: SlaPolicySpec) -> String {
            let policy = create_policy(&self.pool, org, "admin", &spec).unwrap();
            assign(&self.pool, org, "admin", "flow", flow, &policy.id).unwrap();
            policy.id
        }

        fn tick(&mut self) {
            self.evaluator.tick(&self.pool, &self.registry);
        }

        fn gate(&self, flow: &str) -> Arc<ServiceGate> {
            self.registry.refresh_if_stale(&self.pool).unwrap();
            self.registry.gate(flow).expect("the flow is governed")
        }
    }

    fn spec(name: &str) -> SlaPolicySpec {
        SlaPolicySpec {
            name: name.to_string(),
            ..SlaPolicySpec::default()
        }
    }

    async fn call(gate: &Arc<ServiceGate>, outcome: Outcome) {
        gate.admit(AdmitOrigin::Request)
            .await
            .expect("admitted")
            .finish(outcome);
    }

    #[tokio::test]
    async fn status_reports_the_gate_the_window_and_the_open_breaches_of_one_organization() {
        let mut f = Fixture::new();
        f.govern(
            "org-a",
            "flow-1",
            SlaPolicySpec {
                max_concurrency: Some(2),
                call_limit: Some(10),
                call_window_secs: Some(60),
                error_rate_pct: Some(10),
                ..spec("status")
            },
        );
        let gate = f.gate("flow-1");
        call(&gate, Outcome::Error).await;
        let held = gate.admit(AdmitOrigin::Request).await.unwrap();
        f.tick();

        let status = crate::sla::status::service_status(
            &f.pool,
            &f.registry,
            &f.views,
            "org-a",
            "flow-1",
            0,
        )
        .unwrap();
        assert_eq!((status.in_flight, status.max_concurrency), (1, Some(2)));
        let window = status.call_window.unwrap();
        assert_eq!((window.used, window.limit, window.window_secs), (2, 10, 60));
        assert_eq!(window.resets_at_ms, T0 + 60 * SECOND);
        assert_eq!(status.window.unwrap().error_rate_pct, Some(100.0));
        assert_eq!(status.open_breaches.len(), 1);
        assert_eq!(status.open_breaches[0].kind, BreachKind::Errors);

        let other = crate::sla::status::service_status(
            &f.pool,
            &f.registry,
            &f.views,
            "org-b",
            "flow-1",
            0,
        );
        assert_eq!(other.unwrap_err().code(), "not_found");
        assert!(crate::sla::status::list_service_statuses(
            &f.pool,
            &f.registry,
            &f.views,
            "org-b",
            0
        )
        .unwrap()
        .is_empty());
        let all =
            crate::sla::status::list_service_statuses(&f.pool, &f.registry, &f.views, "org-a", 0)
                .unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].open_breaches.len(), 1);
        drop(held);
    }
}
