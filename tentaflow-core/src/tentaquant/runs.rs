// ===== File: tentaquant/runs.rs - T1 execution, its stream and its bookkeeping =====
//
// One run on tier T1 is one `runs` row plus one blocking task on the node that
// received the request (plan §4.1). The row exists from the moment the request
// is accepted - `created → queued → running → { succeeded | failed |
// cancelled }` - so a run is never invisible while it waits for a slot.
//
// Four things live here, and each exists because the obvious implementation
// gets it wrong:
//
//   * a CONCURRENCY GUARD per laboratory. A state vector is the biggest
//     allocation this process makes; letting every request start one turns a
//     lecture room clicking "run" into an out-of-memory kill. Requests past
//     the limit queue in `queued` rather than being refused.
//   * a CANCELLATION token and a WALL CLOCK per run, asked together as one
//     `Limit`. Every loop whose length grows with the request answers to it:
//     the recorded evolution, which Core steps itself because it publishes a
//     frame per gate, and every loop inside the crate - shots AND gates - which
//     take the limit as a `Cancel` hook. Both dimensions matter: the qubit
//     ceiling of plan §4.2 bounds the cost of ONE pass over the state, while
//     the parser accepts programs of up to a million operations, so an
//     unhooked gate loop would hold a cancelled run for the whole simulation.
//     The clock is the laboratory's `cell_timeout_secs`: without it a run
//     nobody cancels holds an execution slot forever, and two of those wedge
//     the laboratory. Cancelling while queued costs nothing at all - no state
//     vector has been allocated.
//   * a STREAM with a monotonic `seq` and a bounded replay buffer (plan
//     §11.2), so a dashboard that lost its connection resumes with
//     `after_seq` instead of losing the evolution. Frames are published from
//     the blocking thread, which is why the buffer is a plain mutex and the
//     wakeup is a `Notify`.
//   * the LIVE-RUN REGISTRY, the ML Studio marker (§3.2). The supervising
//     task lives in the process that started it: after a restart nobody would
//     ever close the row. "Not terminal, on this node, and no marker in THIS
//     process" is the exact condition for an orphan - no time heuristics.

use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use dashmap::DashMap;
use num_complex::Complex64;
use parking_lot::Mutex;
use serde::{Serialize, Serializer};
use tentaflow_protocol::tentaquant::{
    LabSettings, RunArtifactInfo, RunEvent, RunMetrics, RunTile, SimulateOptions, StateKeyframe,
    RUN_EVENT_DONE, RUN_EVENT_METRICS, RUN_EVENT_OUTPUT, RUN_EVENT_STATE_KEYFRAME,
    RUN_STREAM_REPLAY_FRAMES, RUN_TILE_BARS, RUN_TILE_HISTOGRAM, RUN_TILE_STATE,
};
use tentaflow_quantum::ir::OpKind;
use tentaflow_quantum::sim::statevector::{self, Simulator};
use tentaflow_quantum::sim::{stabilizer, Cancel, Device, Precision};

/// Device every run on this node uses. The state-vector crate can also put the
/// register on a GPU (`Device::Auto`/`Device::Wgpu`, its `wgpu` feature), which
/// Core does not build; naming the device here rather than defaulting to it
/// keeps that a deliberate change with a target picker behind it (plan 18.11).
const NODE_DEVICE: Device = Device::Cpu;
use tentaflow_quantum::{Circuit, Error as QuantumError};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use super::{cas, circuit, db, keyframes};
use crate::db::DbPool;

/// Mime types of the outputs a T1 run produces (plan §4.3). They are the same
/// strings the kernel tier will emit through `IPython.display`, so a notebook
/// cell renders identically whichever tier filled it.
pub(crate) const MIME_COUNTS: &str = "application/x-tentaquant-counts+json";
pub(crate) const MIME_STATE: &str = "application/x-tentaquant-state+json";
const MIME_PROBS: &str = "application/x-tentaquant-probs+json";
const MIME_KEYFRAMES: &str = "application/x-tentaquant-keyframes+cbor";
/// The scientific package of a run (plan §13.6). It is not produced by the
/// executor but by an explicit export, and it is the one artifact of a run
/// that is not JSON or CBOR.
pub(crate) const MIME_EXPORT: &str = "application/zip";

/// Outputs at most this large travel inside the mime bundle; anything bigger
/// goes to the content store and the bundle carries the reference (plan §4.3).
const INLINE_OUTPUT_BYTES: usize = 64 * 1024;

/// Hard ceiling on a stored state artifact (§18 decision 9), measured on what
/// is actually WRITTEN - the JSON of the flat interleaved amplitude array, not
/// the 16 bytes per amplitude the vector occupies in memory. A run over it
/// keeps its counts and its keyframes and says the state was not stored, so
/// the laboratory's directory never receives a gigabyte nobody asked for.
pub(crate) const MAX_STATE_ARTIFACT_BYTES: u64 = 64 * 1024 * 1024;

/// Bloch vectors a `state` tile carries. The tile is a row of spheres in a
/// card (mockup Q16): past a handful they are dots, and the full register is
/// one click away in the run view.
const TILE_BLOCH_QUBITS: usize = 6;

/// Message a run orphaned by a Core restart is closed with.
const ORPHAN_ERROR: &str = "run interrupted by a TentaFlow restart - start it again";

/// Reason a stream ends with; the consumer forwards these to the browser.
pub const END_COMPLETED: &str = "completed";
pub const END_CANCELLED: &str = "cancelled";
pub const END_GAP: &str = "gap";
pub const END_NOT_FOUND: &str = "not_found";

/// How long a finished run's frames stay replayable in memory. After that the
/// stream is dropped and a subscriber is answered from the row and the stored
/// artifacts instead.
const STREAM_RETENTION: Duration = Duration::from_secs(10 * 60);

// =============================================================================
// Live runs, cancellation and the per-laboratory slot count
// =============================================================================

fn live_runs() -> &'static Mutex<HashSet<String>> {
    static LIVE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn cancel_tokens() -> &'static DashMap<String, CancellationToken> {
    static TOKENS: OnceLock<DashMap<String, CancellationToken>> = OnceLock::new();
    TOKENS.get_or_init(DashMap::new)
}

/// Arms a run: the supervision marker and the cancellation token, in one act.
///
/// The CALLER arms it before spawning the supervising task, and that ordering
/// is load-bearing twice over. A spawned task does not run until the runtime
/// polls it, and in that window the row exists in `created` with nobody
/// watching: a concurrent `RunGet` would read it as orphaned and close it, and
/// a concurrent cancel would find no token and force the row shut. Arming
/// first makes both windows empty.
pub fn arm(run_id: &str) -> CancellationToken {
    let token = CancellationToken::new();
    live_runs().lock().insert(run_id.to_string());
    cancel_tokens().insert(run_id.to_string(), token.clone());
    token
}

/// Drops the marker and the token after the supervising task ends, whatever
/// the outcome.
pub fn disarm(run_id: &str) {
    live_runs().lock().remove(run_id);
    cancel_tokens().remove(run_id);
}

pub fn is_local_run_live(run_id: &str) -> bool {
    live_runs().lock().contains(run_id)
}

/// Asks a live run to stop. `false` means this process is not running it -
/// the caller then decides whether the row is finished or orphaned.
pub fn request_cancel(run_id: &str) -> bool {
    match cancel_tokens().get(run_id) {
        Some(token) => {
            token.cancel();
            true
        }
        None => false,
    }
}

struct Slots {
    semaphore: Arc<Semaphore>,
    /// Permits the semaphore accounts for right now: the ones runs hold plus
    /// the ones waiting to be taken.
    issued: usize,
    /// Permits still owed for removal. A shrink cannot take a permit away from
    /// a run already using it, so the part it could not take now is remembered
    /// and collected as runs finish. Remembering it - rather than parking a
    /// task on the acquisitions - is what keeps a shrink, a grow and a second
    /// shrink from each spending permits the others counted on.
    debt: usize,
}

fn slot_map() -> &'static DashMap<String, Slots> {
    static SLOTS: OnceLock<DashMap<String, Slots>> = OnceLock::new();
    SLOTS.get_or_init(DashMap::new)
}

/// The laboratory's execution slots, resized to the current setting.
///
/// The effective ceiling is `issued - debt`, and every resize restores it to
/// the setting: growing cancels outstanding debt before minting new permits,
/// shrinking takes what is free and books the rest as debt.
fn slots(instance_id: &str, limit: u32) -> Arc<Semaphore> {
    let limit = limit.max(1) as usize;
    let mut entry = slot_map()
        .entry(instance_id.to_string())
        .or_insert_with(|| Slots {
            semaphore: Arc::new(Semaphore::new(limit)),
            issued: limit,
            debt: 0,
        });
    let effective = entry.issued - entry.debt;
    match effective.cmp(&limit) {
        Ordering::Less => {
            let mut missing = limit - effective;
            // Debt first: a shrink that never completed must not later take
            // permits from the grow that replaced it, which is exactly how a
            // laboratory ends up running fewer slots than its setting says.
            let cancelled = missing.min(entry.debt);
            entry.debt -= cancelled;
            missing -= cancelled;
            if missing > 0 {
                entry.semaphore.add_permits(missing);
                entry.issued += missing;
            }
        }
        Ordering::Greater => {
            let surplus = effective - limit;
            let taken = entry.semaphore.forget_permits(surplus);
            entry.issued -= taken;
            entry.debt += surplus - taken;
        }
        Ordering::Equal => {}
    }
    entry.semaphore.clone()
}

/// Hands a finished run's slot back and settles what a lowered limit could not
/// take while the run held it.
fn release_slot(instance_id: &str, permit: OwnedSemaphorePermit) {
    drop(permit);
    if let Some(mut entry) = slot_map().get_mut(instance_id) {
        if entry.debt > 0 {
            let taken = entry.semaphore.forget_permits(entry.debt);
            entry.debt -= taken;
            entry.issued -= taken;
        }
    }
}

// =============================================================================
// The run stream (plan §11.2)
// =============================================================================

struct StreamState {
    frames: VecDeque<RunEvent>,
    next_seq: u64,
    closed: Option<String>,
    closed_at: Option<Instant>,
}

/// One run's frame buffer. Public because a subscriber holds it across polls;
/// its state stays private, so frames can only be added through `publish`.
pub struct RunStream {
    state: Mutex<StreamState>,
    notify: Notify,
}

fn stream_map() -> &'static DashMap<String, Arc<RunStream>> {
    static STREAMS: OnceLock<DashMap<String, Arc<RunStream>>> = OnceLock::new();
    STREAMS.get_or_init(DashMap::new)
}

/// Drops the streams of runs that finished long enough ago. Called from every
/// path that creates or reads a stream - a laboratory whose last run ended
/// would otherwise hold its 512-frame buffer until some future run started -
/// so no task is needed to reclaim the buffers. The scan is over one entry per
/// recent run, which is why a subscriber can afford it on each poll.
fn sweep_streams() {
    let stale: Vec<String> = stream_map()
        .iter()
        .filter(|entry| {
            entry
                .value()
                .state
                .lock()
                .closed_at
                .is_some_and(|at| at.elapsed() > STREAM_RETENTION)
        })
        .map(|entry| entry.key().clone())
        .collect();
    for run_id in stale {
        stream_map().remove(&run_id);
    }
}

/// Opens the stream of a run before its first frame is published.
pub fn open_stream(run_id: &str) {
    sweep_streams();
    stream_map().insert(
        run_id.to_string(),
        Arc::new(RunStream {
            state: Mutex::new(StreamState {
                frames: VecDeque::new(),
                next_seq: 1,
                closed: None,
                closed_at: None,
            }),
            notify: Notify::new(),
        }),
    );
}

/// Appends one frame and wakes every subscriber. Callable from the blocking
/// executor thread: the buffer is a plain mutex and `notify_waiters` needs no
/// runtime context.
fn publish(run_id: &str, mut event: RunEvent) {
    let Some(stream) = stream_map().get(run_id).map(|e| e.value().clone()) else {
        return;
    };
    {
        let mut state = stream.state.lock();
        if state.closed.is_some() {
            return;
        }
        event.seq = state.next_seq;
        state.next_seq += 1;
        state.frames.push_back(event);
        while state.frames.len() > RUN_STREAM_REPLAY_FRAMES {
            state.frames.pop_front();
        }
    }
    stream.notify.notify_waiters();
}

fn event(kind: &str) -> RunEvent {
    RunEvent {
        seq: 0,
        kind: kind.to_string(),
        output: None,
        keyframe: None,
        metrics: None,
        run: None,
    }
}

pub(crate) fn publish_output(run_id: &str, output: RunArtifactInfo) {
    publish(
        run_id,
        RunEvent {
            output: Some(output),
            ..event(RUN_EVENT_OUTPUT)
        },
    );
}

fn publish_keyframe(run_id: &str, keyframe: StateKeyframe) {
    publish(
        run_id,
        RunEvent {
            keyframe: Some(keyframe),
            ..event(RUN_EVENT_STATE_KEYFRAME)
        },
    );
}

fn publish_metrics(run_id: &str, metrics: RunMetrics) {
    publish(
        run_id,
        RunEvent {
            metrics: Some(metrics),
            ..event(RUN_EVENT_METRICS)
        },
    );
}

/// Publishes the terminal frame and closes the stream with a reason.
///
/// `run` is the row the subscriber ends on. It is `None` only when there is no
/// row left to send - the run's project was deleted while it executed, and the
/// cascade took the row with it. The stream is closed all the same: an open
/// stream is never swept, so its replay buffer would stay in memory for the
/// life of the process.
pub fn close_stream(
    run_id: &str,
    run: Option<tentaflow_protocol::tentaquant::RunInfo>,
    reason: &str,
) {
    publish(
        run_id,
        RunEvent {
            run,
            ..event(RUN_EVENT_DONE)
        },
    );
    if let Some(stream) = stream_map().get(run_id).map(|e| e.value().clone()) {
        {
            let mut state = stream.state.lock();
            state.closed = Some(reason.to_string());
            state.closed_at = Some(Instant::now());
        }
        stream.notify.notify_waiters();
    }
}

/// What a subscriber gets for one poll.
pub enum StreamRead {
    /// Frames after the cursor, and the close reason once the run ended.
    Frames {
        frames: Vec<RunEvent>,
        closed: Option<String>,
    },
    /// The cursor is older than the replay buffer: the timeline has a hole in
    /// it, and saying so is the only honest answer (plan §11.2).
    Gap,
    /// No stream for this run in this process - it finished long ago, or it
    /// never ran here.
    Unknown,
}

pub fn read_stream(run_id: &str, after_seq: u64) -> StreamRead {
    sweep_streams();
    let Some(stream) = stream_map().get(run_id).map(|e| e.value().clone()) else {
        return StreamRead::Unknown;
    };
    let state = stream.state.lock();
    if let Some(oldest) = state.frames.front().map(|f| f.seq) {
        // Saturating: the cursor comes from the network and must not wrap.
        if after_seq.saturating_add(1) < oldest {
            return StreamRead::Gap;
        }
    }
    StreamRead::Frames {
        frames: state
            .frames
            .iter()
            .filter(|f| f.seq > after_seq)
            .cloned()
            .collect(),
        closed: state.closed.clone(),
    }
}

/// Wakeup handle a subscriber parks on between polls.
pub fn stream_handle(run_id: &str) -> Option<Arc<RunStream>> {
    sweep_streams();
    stream_map().get(run_id).map(|e| e.value().clone())
}

impl RunStream {
    /// Parks until a frame is published, at most `timeout`.
    ///
    /// The bound is not a poll loop: `notify_waiters` stores no permit, so a
    /// frame published between a subscriber's read and its await would leave
    /// it parked until the NEXT frame. The timeout closes that window, and in
    /// the common case the notification is what wakes it.
    pub async fn wait_for_change(&self, timeout: Duration) {
        let _ = tokio::time::timeout(timeout, self.notify.notified()).await;
    }
}

/// How long a subscriber parks before it re-reads regardless.
pub const STREAM_POLL: Duration = Duration::from_millis(250);

// =============================================================================
// Orphan reconciliation (plan §3.2)
// =============================================================================

/// Closes a run this node left open across a restart. The condition is exact:
/// not terminal, placed on THIS node, and no supervision marker in this
/// process. Returns whether the row was closed.
pub fn reconcile_orphan_local_run(
    pool: &DbPool,
    run: &mut db::RunRecord,
    local_node_id: &str,
) -> bool {
    if db::is_terminal_status(&run.status) {
        return false;
    }
    if run.node_id.as_deref() != Some(local_node_id) {
        return false;
    }
    if is_local_run_live(&run.id) {
        return false;
    }
    if db::finish_run(pool, &run.id, "failed", Some(ORPHAN_ERROR), None).unwrap_or(false) {
        run.status = "failed".to_string();
        run.error = Some(ORPHAN_ERROR.to_string());
        return true;
    }
    false
}

// =============================================================================
// Execution
// =============================================================================

/// Everything one T1 run needs, gathered before the task is spawned so the
/// executor touches no request state.
pub struct Job {
    pub instance_id: String,
    pub run_id: String,
    pub cell_id: String,
    pub circuit: Circuit,
    pub options: SimulateOptions,
    pub settings: LabSettings,
    pub data_dir: PathBuf,
    pub pool: DbPool,
}

/// Outcome of the blocking phase.
enum Outcome {
    Finished(RunMetrics),
    Cancelled,
    Failed(String),
}

/// Why the executor left a loop before the work was done.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stop {
    Cancelled,
    /// The laboratory's `cell_timeout_secs` elapsed. It is a FAILURE and not a
    /// cancellation: nobody asked for it, and the run view has to be able to
    /// say that the limit - not a person - ended the run.
    TimedOut,
}

/// The cancel token and the wall clock of one run, checked together.
struct Limit<'a> {
    cancel: &'a CancellationToken,
    deadline: Instant,
    timeout_secs: u32,
}

impl Limit<'_> {
    fn stopped(&self) -> Option<Stop> {
        if self.cancel.is_cancelled() {
            return Some(Stop::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Some(Stop::TimedOut);
        }
        None
    }

    fn outcome(&self, stop: Stop) -> Outcome {
        match stop {
            Stop::Cancelled => Outcome::Cancelled,
            Stop::TimedOut => Outcome::Failed(format!(
                "run exceeded this laboratory's time limit of {} s",
                self.timeout_secs
            )),
        }
    }
}

/// The state vector as the artifact stores it: `{"numQubits": n, "amplitudes":
/// [re0, im0, re1, im1, ...]}`. Serialized straight from the amplitude slice -
/// building a `serde_json::Value` first would hold the whole state a second
/// time before the string is even produced.
struct StatePayload<'a> {
    num_qubits: u32,
    amplitudes: &'a [Complex64],
}

impl Serialize for StatePayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("state", 2)?;
        state.serialize_field("numQubits", &self.num_qubits)?;
        state.serialize_field("amplitudes", &Amplitudes(self.amplitudes))?;
        state.end()
    }
}

struct Amplitudes<'a>(&'a [Complex64]);

/// Interleaved `[re0, im0, re1, im1, ...]` - the layout the wasm tier hands the
/// browser (`tentaflow-quantum/src/wasm.rs`) and the only one `tf-mime-output`
/// reads back. A T1 state output has to be the same numbers in the same order
/// as the T0 one, or the same renderer draws one of them and not the other
/// (plan §4.1: one artefact, one front end, one set of numbers).
impl Serialize for Amplitudes<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().flat_map(|a| [a.re, a.im]))
    }
}

/// The measurement distribution of the same state, in the same shape.
struct ProbabilityPayload<'a> {
    num_qubits: u32,
    amplitudes: &'a [Complex64],
}

impl Serialize for ProbabilityPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("probabilities", 2)?;
        state.serialize_field("numQubits", &self.num_qubits)?;
        state.serialize_field("probabilities", &Probabilities(self.amplitudes))?;
        state.end()
    }
}

struct Probabilities<'a>(&'a [Complex64]);

impl Serialize for Probabilities<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|a| a.norm_sqr()))
    }
}

/// Runs the job to completion on the calling (blocking) thread, publishing
/// frames and storing outputs as they are produced.
fn execute(job: &Job, cancel: &CancellationToken) -> Outcome {
    let started = Instant::now();
    let timeout_secs = job.settings.cell_timeout_secs.max(1);
    let limit = Limit {
        cancel,
        deadline: started + Duration::from_secs(timeout_secs as u64),
        timeout_secs,
    };
    let num_qubits = job.circuit.num_qubits() as u32;
    let options = circuit::sim_options(&job.options, job.settings.max_qubits_core);
    let clifford = job.circuit.is_clifford();
    let wants_amplitudes = job.options.want_state || job.options.want_probabilities;
    let steps = job.circuit.ops().len();
    let mut wants_evolution = circuit::records_evolution(&job.options, num_qubits, clifford);
    // The keyframe budgets are allocation sizes and they come from the wire, so
    // they are checked before anything is allocated. What happens next depends
    // on WHO asked: an explicit "record evolution" that cannot fit is a
    // refusal (the dispatch handler already refuses it before the row exists,
    // and this is the same answer for every other caller), while the size rule
    // of §13.6 recording it by default must never turn a runnable circuit into
    // a run that cannot start - it drops the recording and says why.
    let mut evolution_note = None;
    if wants_evolution {
        if let Err(reason) = circuit::validate_keyframe_budget(num_qubits, steps, &job.options) {
            if job.options.record_evolution == Some(true) {
                return Outcome::Failed(reason);
            }
            wants_evolution = false;
            evolution_note = Some(reason);
        }
    }

    // `auto` follows the browser tier: the tableau is chosen only when it can
    // answer everything that was asked for, because it has no amplitudes.
    let stabilizer_method = match job.options.method.as_str() {
        "statevector" => false,
        "stabilizer" => {
            if !clifford {
                return Outcome::Failed(
                    "the circuit is not Clifford, so the stabilizer method cannot run it"
                        .to_string(),
                );
            }
            if wants_amplitudes || wants_evolution {
                return Outcome::Failed(
                    "the stabilizer tableau has no amplitudes; ask for the statevector method"
                        .to_string(),
                );
            }
            true
        }
        _ => clifford && !wants_amplitudes && !wants_evolution,
    };

    let mut metrics = RunMetrics {
        duration_ms: 0,
        qubits: num_qubits,
        clbits: job.circuit.num_clbits() as u32,
        shots: 0,
        // The peak, not one copy of it: a run that stores its state reads the
        // amplitudes back into a fresh `Complex64` vector that lives beside
        // the simulator's own, and a run view that reported half of that would
        // under-report what the node actually spent.
        memory_bytes: if stabilizer_method {
            0
        } else {
            circuit::state_bytes(num_qubits, options.precision)
                + if wants_amplitudes {
                    circuit::read_back_bytes(num_qubits)
                } else {
                    0
                }
        },
        gates: job
            .circuit
            .ops()
            .iter()
            .filter(|op| matches!(op.kind, OpKind::Gate { .. }))
            .count() as u32,
        keyframes: 0,
        method: if stabilizer_method {
            "stabilizer".to_string()
        } else {
            "statevector".to_string()
        },
        precision: if options.precision == Precision::Single {
            "single".to_string()
        } else {
            "double".to_string()
        },
        seed: options.seed,
        evolution_note,
        backend: String::new(),
        // Recorded here, at the run, so the method note of an export names the
        // build that computed the numbers and not the one that packaged them.
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        state_note: None,
    };
    let mut seq: u32 = 0;
    // The summary the client draws the gallery tile from (plan §18 decision
    // 27). The measured histogram if the circuit produced one, otherwise the
    // final state - a run without either has nothing to picture.
    let mut tile: Option<RunTile> = None;

    // Phase 1 - the evolution. The only pass that can produce keyframes: a
    // measurement collapses the register, so a stepped run and a sampled
    // histogram cannot share one pass. It is stepped here rather than inside
    // the crate because a frame is published per gate and the limits are
    // checked per gate.
    let mut recorded: Vec<StateKeyframe> = Vec::new();
    let mut final_amplitudes = None;
    if !stabilizer_method && wants_evolution {
        let mut simulator = match Simulator::with_device(&job.circuit, &options, NODE_DEVICE) {
            Ok(simulator) => simulator,
            Err(error) => return Outcome::Failed(error.to_string()),
        };
        metrics.backend = simulator.backend_name().to_string();
        let budget = keyframes::options(
            job.options.keyframe_top_k,
            job.options.keyframe_probs_top,
            &job.options.keyframe_pairs,
        );
        while simulator.step() {
            if let Some(stop) = limit.stopped() {
                return limit.outcome(stop);
            }
            match simulator.keyframe(&budget) {
                Ok(frame) => {
                    let wire = keyframes::to_wire(&frame);
                    publish_keyframe(&job.run_id, wire.clone());
                    recorded.push(wire);
                }
                Err(error) => return Outcome::Failed(error.to_string()),
            }
        }
        metrics.keyframes = recorded.len() as u32;
        // The stepped pass ends on the final state, so phase 3 can keep it
        // instead of simulating the circuit a second time - but ONLY when the
        // state was asked for. A full read-back is 2^n amplitudes next to the
        // simulator's own copy of them, which is the allocation the qubit
        // ceiling and the slot count exist to bound.
        if wants_amplitudes && statevector::require_unitary(&job.circuit).is_ok() {
            final_amplitudes = Some(simulator.amplitudes());
        }
        match store_keyframes(job, &recorded) {
            Ok(Some(output)) => {
                if let Err(error) = persist_output(job, &mut seq, output) {
                    return Outcome::Failed(error.to_string());
                }
            }
            Ok(None) => {}
            Err(error) => return Outcome::Failed(error.to_string()),
        }
    }

    if let Some(stop) = limit.stopped() {
        return limit.outcome(stop);
    }

    // Phase 2 - the histogram. A circuit with no classical bits has nothing to
    // sample, which is a property of the circuit and not a failure: its answer
    // is the state below.
    if job.options.shots > 0 && job.circuit.num_clbits() > 0 {
        // The shot loop is the crate's, and so is the decision of which one to
        // run: a circuit whose final state depends on an outcome is replayed
        // once per shot, everything else is sampled from one pass over the
        // state. What Core adds is the ability to END it - the `Cancel` hook is
        // asked as the shots are consumed, so a run stops within one replay of
        // the ask instead of at the histogram.
        let stop_asked = || limit.stopped().is_some();
        let hook = Cancel::new(&stop_asked);
        let sampled = if stabilizer_method {
            stabilizer::run(&job.circuit, &options, job.options.shots, hook)
        } else {
            statevector::run(&job.circuit, &options, NODE_DEVICE, job.options.shots, hook)
        };
        let result = match sampled {
            Ok(result) => result,
            // The crate reports only THAT the hook stopped it; which of the two
            // limits fired is Core's bookkeeping, and a race between them ends
            // as a cancellation because that is the one a person asked for.
            Err(QuantumError::Cancelled) => {
                return limit.outcome(limit.stopped().unwrap_or(Stop::Cancelled))
            }
            Err(error) => return Outcome::Failed(error.to_string()),
        };
        metrics.shots = result.shots;
        tile = Some(histogram_tile(&result.counts, result.shots));
        if metrics.backend.is_empty() {
            metrics.backend = if stabilizer_method {
                "stabilizer".to_string()
            } else {
                "cpu".to_string()
            };
        }
        let payload = serde_json::json!({
            "counts": result.counts,
            "shots": result.shots,
            "numQubits": num_qubits,
            "numClbits": metrics.clbits,
        });
        let output = match build_output(job, MIME_COUNTS, &payload) {
            Ok(output) => output,
            Err(error) => return Outcome::Failed(error.to_string()),
        };
        if let Err(error) = persist_output(job, &mut seq, output) {
            return Outcome::Failed(error.to_string());
        }
    }

    if let Some(stop) = limit.stopped() {
        return limit.outcome(stop);
    }

    // Phase 3 - the state vector, when the circuit has one and it fits the
    // store. Above the ceiling the run keeps everything else and says so.
    if wants_amplitudes && !stabilizer_method {
        if let Err(reason) = statevector::require_unitary(&job.circuit) {
            metrics.state_note = Some(reason.to_string());
        } else if circuit::state_json_bytes(num_qubits) > MAX_STATE_ARTIFACT_BYTES {
            metrics.state_note = Some(format!(
                "the state vector of {num_qubits} qubits serializes to about {} bytes, over the \
                 {MAX_STATE_ARTIFACT_BYTES} byte artifact limit, so only the counts and the \
                 evolution were stored",
                circuit::state_json_bytes(num_qubits)
            ));
        } else {
            let amplitudes = match final_amplitudes {
                Some(amplitudes) => amplitudes,
                None => {
                    // The same hook as the histogram, for the same reason: this
                    // is one pass over the state PER GATE, so without it a
                    // cancelled run would still simulate the whole program.
                    let stop_asked = || limit.stopped().is_some();
                    let simulated = statevector::statevector(
                        &job.circuit,
                        &options,
                        NODE_DEVICE,
                        Cancel::new(&stop_asked),
                    );
                    match simulated {
                        Ok(amplitudes) => amplitudes,
                        Err(QuantumError::Cancelled) => {
                            return limit.outcome(limit.stopped().unwrap_or(Stop::Cancelled))
                        }
                        Err(error) => return Outcome::Failed(error.to_string()),
                    }
                }
            };
            if metrics.backend.is_empty() {
                metrics.backend = "cpu".to_string();
            }
            if tile.is_none() {
                tile = Some(state_tile(&amplitudes, num_qubits));
            }
            if job.options.want_state {
                let payload = StatePayload {
                    num_qubits,
                    amplitudes: &amplitudes,
                };
                let output = match build_output(job, MIME_STATE, &payload) {
                    Ok(output) => output,
                    Err(error) => return Outcome::Failed(error.to_string()),
                };
                if let Err(error) = persist_output(job, &mut seq, output) {
                    return Outcome::Failed(error.to_string());
                }
            }
            if job.options.want_probabilities {
                let payload = ProbabilityPayload {
                    num_qubits,
                    amplitudes: &amplitudes,
                };
                let output = match build_output(job, MIME_PROBS, &payload) {
                    Ok(output) => output,
                    Err(error) => return Outcome::Failed(error.to_string()),
                };
                if let Err(error) = persist_output(job, &mut seq, output) {
                    return Outcome::Failed(error.to_string());
                }
            }
        }
    }

    if metrics.backend.is_empty() {
        metrics.backend = "cpu".to_string();
    }
    // A tile that cannot be written is not worth failing a finished run over:
    // the gallery shows the run without a picture, and the numbers it stands
    // for are already stored.
    if let Some(tile) = tile.filter(|tile| !tile.counts_top.is_empty()) {
        if let Err(error) = store_tile(job, &tile) {
            tracing::warn!("tentaquant run '{}': tile not stored: {error}", job.run_id);
        }
    }
    metrics.duration_ms = started.elapsed().as_millis() as u64;
    publish_metrics(&job.run_id, metrics.clone());
    Outcome::Finished(metrics)
}

/// The `histogram` tile: the heaviest measured bitstrings with the probability
/// each was measured with (plan §13.6, mockup Q16).
fn histogram_tile(counts: &std::collections::BTreeMap<String, u64>, shots: u64) -> RunTile {
    let total = if shots > 0 {
        shots as f64
    } else {
        counts.values().sum::<u64>().max(1) as f64
    };
    RunTile {
        kind: RUN_TILE_HISTOGRAM.to_string(),
        // Selected over BORROWED keys and cloned only at the end: a million
        // shots can leave a million distinct outcomes, and a tile with eight
        // bars must not copy every one of them to find them.
        counts_top: top_bars(
            counts
                .iter()
                .map(|(bits, count)| (bits.as_str(), *count as f64 / total)),
        )
        .into_iter()
        .map(|(bits, weight)| (bits.to_string(), weight))
        .collect(),
        series: Vec::new(),
        bloch: Vec::new(),
    }
}

/// The `state` tile: a row of Bloch vectors plus the heaviest exact
/// probabilities, for a run that never measured.
fn state_tile(amplitudes: &[Complex64], num_qubits: u32) -> RunTile {
    let width = num_qubits as usize;
    // The vectors come from the same single pass the keyframes use, so a tile
    // and a frame of the same state never disagree.
    let bloch = tentaflow_quantum::sim::analysis::bloch_vectors(amplitudes, width)
        .map(|mut vectors| {
            vectors.truncate(TILE_BLOCH_QUBITS);
            vectors
        })
        .unwrap_or_default();
    RunTile {
        kind: RUN_TILE_STATE.to_string(),
        // Ranked by INDEX and rendered afterwards: formatting a bitstring per
        // amplitude would be 2^28 short-lived strings at the qubit ceiling,
        // for a tile that shows eight of them.
        counts_top: top_bars(
            amplitudes
                .iter()
                .enumerate()
                .map(|(index, amplitude)| (index, amplitude.norm_sqr())),
        )
        .into_iter()
        .map(|(index, weight)| (statevector::bitstring(index, width), weight))
        .collect(),
        series: Vec::new(),
        bloch,
    }
}

/// The heaviest [`RUN_TILE_BARS`] weights of a distribution, biggest first.
///
/// One pass, holding at most eight candidates: the input is a whole state
/// vector or a whole histogram, and collecting it before sorting would size a
/// temporary by the register rather than by the tile. Ties keep the smaller
/// key, so two runs of one circuit produce the same tile.
fn top_bars<K, I: IntoIterator<Item = (K, f64)>>(weights: I) -> Vec<(K, f64)> {
    let mut bars: Vec<(K, f64)> = Vec::with_capacity(RUN_TILE_BARS + 1);
    for (key, weight) in weights {
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        if bars.len() == RUN_TILE_BARS && weight <= bars[RUN_TILE_BARS - 1].1 {
            continue;
        }
        // `>=` keeps an equal weight BEHIND the ones already held, and both
        // callers hand their entries over in ascending key order, so the
        // tie-break is the smaller key without a second sort. With `>` the
        // newcomer would jump ahead of its equals and the tile of one circuit
        // would depend on the order the outcomes happened to arrive in.
        let at = bars.partition_point(|(_, held)| *held >= weight);
        bars.insert(at, (key, weight));
        bars.truncate(RUN_TILE_BARS);
    }
    bars
}

/// Writes the tile onto the run row. It is not a cell output and never becomes
/// one: no cell produced it, and a `cell_outputs` row would make a notebook
/// render it as a result of the cell that ran the circuit.
fn store_tile(job: &Job, tile: &RunTile) -> Result<()> {
    db::set_run_tile(&job.pool, &job.run_id, &serde_json::to_string(tile)?)
}

/// Stores the recorded evolution as one CBOR artifact and points the run row
/// at it. `None` when nothing was recorded.
fn store_keyframes(job: &Job, frames: &[StateKeyframe]) -> Result<Option<RunArtifactInfo>> {
    if frames.is_empty() {
        return Ok(None);
    }
    let bytes = keyframes::encode_bundle(frames)?;
    let size_bytes = bytes.len() as u64;
    // The budget check refuses a series this large before the run starts; a
    // bundle that still comes out over the limit means the estimate and the
    // encoder disagree, and storing it anyway is how a laboratory directory
    // fills up unnoticed.
    if size_bytes > circuit::MAX_KEYFRAME_BUNDLE_BYTES {
        return Err(anyhow!(
            "recorded evolution of {size_bytes} bytes exceeds the {} byte limit",
            circuit::MAX_KEYFRAME_BUNDLE_BYTES
        ));
    }
    let sha256 = cas::store_blob(&job.data_dir, &bytes)?;
    db::set_run_keyframes(&job.pool, &job.run_id, &sha256)?;
    Ok(Some(RunArtifactInfo {
        cell_id: job.cell_id.clone(),
        seq: 0,
        mime: MIME_KEYFRAMES.to_string(),
        size_bytes,
        sha256: Some(sha256),
        inline_json: None,
    }))
}

/// One JSON output, inline when it is small and in the content store when it
/// is not (plan §4.3).
fn build_output<T: Serialize>(job: &Job, mime: &str, payload: &T) -> Result<RunArtifactInfo> {
    let json = serde_json::to_string(payload)?;
    let size_bytes = json.len() as u64;
    if json.len() <= INLINE_OUTPUT_BYTES {
        return Ok(RunArtifactInfo {
            cell_id: job.cell_id.clone(),
            seq: 0,
            mime: mime.to_string(),
            size_bytes,
            sha256: None,
            inline_json: Some(json),
        });
    }
    let sha256 = cas::store_blob(&job.data_dir, json.as_bytes())?;
    Ok(RunArtifactInfo {
        cell_id: job.cell_id.clone(),
        seq: 0,
        mime: mime.to_string(),
        size_bytes,
        sha256: Some(sha256),
        inline_json: None,
    })
}

/// Writes one output to `cell_outputs` and streams it. The stored `mime_json`
/// IS a Jupyter mime bundle, so exporting the notebook later is serialization
/// rather than conversion (plan §4.3).
fn persist_output(job: &Job, seq: &mut u32, mut output: RunArtifactInfo) -> Result<()> {
    output.seq = *seq;
    *seq += 1;
    let value = match (&output.inline_json, &output.sha256) {
        (Some(json), _) => serde_json::from_str::<serde_json::Value>(json)
            .map_err(|e| anyhow!("output payload is not JSON: {e}"))?,
        (None, Some(sha256)) => serde_json::json!({
            "sha256": sha256,
            "size_bytes": output.size_bytes,
        }),
        (None, None) => serde_json::Value::Null,
    };
    let bundle = serde_json::json!({ output.mime.clone(): value });
    db::append_cell_output(
        &job.pool,
        &db::CellOutputRecord {
            run_id: job.run_id.clone(),
            cell_id: output.cell_id.clone(),
            seq: output.seq,
            mime_json: serde_json::to_string(&bundle)?,
            artifact_sha256: output.sha256.clone(),
        },
    )?;
    publish_output(&job.run_id, output);
    Ok(())
}

/// Reads one run's outputs back as wire artifacts. Inline payloads come out of
/// the mime bundle; stored ones are named by their hash and fetched with a
/// signed URL.
pub fn artifacts_of(pool: &DbPool, run_id: &str) -> Result<Vec<RunArtifactInfo>> {
    let mut out = Vec::new();
    for record in db::cell_outputs(pool, run_id)? {
        let bundle: serde_json::Value = serde_json::from_str(&record.mime_json)
            .map_err(|e| anyhow!("stored mime bundle is not JSON: {e}"))?;
        let Some((mime, value)) = bundle.as_object().and_then(|m| m.iter().next()) else {
            continue;
        };
        let inline_json = if record.artifact_sha256.is_none() {
            Some(value.to_string())
        } else {
            None
        };
        let size_bytes = match (
            &inline_json,
            value.get("size_bytes").and_then(|v| v.as_u64()),
        ) {
            (Some(json), _) => json.len() as u64,
            (None, Some(size)) => size,
            (None, None) => 0,
        };
        out.push(RunArtifactInfo {
            cell_id: record.cell_id,
            seq: record.seq,
            mime: mime.clone(),
            size_bytes,
            sha256: record.artifact_sha256,
            inline_json,
        });
    }
    Ok(out)
}

/// The counts artifact of a run, as the executor wrote it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredCounts {
    pub counts: std::collections::BTreeMap<String, u64>,
    pub shots: u64,
}

/// The final state artifact of a run, as the executor wrote it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredState {
    pub num_qubits: u32,
    pub amplitudes: Vec<Complex64>,
}

/// One stored output of a run by mime type, whether it travelled inline or
/// went to the content store. `None` when the run produced no such output.
fn stored_output(
    pool: &DbPool,
    data_dir: &Path,
    run_id: &str,
    mime: &str,
) -> Result<Option<serde_json::Value>> {
    for record in db::cell_outputs(pool, run_id)? {
        let bundle: serde_json::Value = serde_json::from_str(&record.mime_json)
            .map_err(|e| anyhow!("stored mime bundle is not JSON: {e}"))?;
        let Some((stored_mime, value)) = bundle.as_object().and_then(|m| m.iter().next()) else {
            continue;
        };
        if stored_mime != mime {
            continue;
        }
        return match &record.artifact_sha256 {
            None => Ok(Some(value.clone())),
            Some(sha256) => {
                let bytes = cas::read_blob(data_dir, sha256)?;
                Ok(Some(serde_json::from_slice(&bytes).map_err(|e| {
                    anyhow!("stored output of run '{run_id}' is not JSON: {e}")
                })?))
            }
        };
    }
    Ok(None)
}

/// The measured histogram of a run. The reader lives next to the writer so the
/// artifact's shape is defined in exactly one place.
pub fn stored_counts(pool: &DbPool, data_dir: &Path, run_id: &str) -> Result<Option<StoredCounts>> {
    let Some(value) = stored_output(pool, data_dir, run_id, MIME_COUNTS)? else {
        return Ok(None);
    };
    let counts = value
        .get("counts")
        .and_then(|c| c.as_object())
        .ok_or_else(|| anyhow!("counts artifact of run '{run_id}' has no counts object"))?
        .iter()
        .map(|(bits, count)| {
            let count = count
                .as_u64()
                .ok_or_else(|| anyhow!("count of '{bits}' is not a number"))?;
            Ok((bits.clone(), count))
        })
        .collect::<Result<std::collections::BTreeMap<String, u64>>>()?;
    let shots = value
        .get("shots")
        .and_then(|s| s.as_u64())
        .unwrap_or_else(|| counts.values().sum());
    Ok(Some(StoredCounts { counts, shots }))
}

/// The final state vector of a run, read back from `[re0, im0, re1, im1, …]`.
pub fn stored_state(pool: &DbPool, data_dir: &Path, run_id: &str) -> Result<Option<StoredState>> {
    let Some(value) = stored_output(pool, data_dir, run_id, MIME_STATE)? else {
        return Ok(None);
    };
    let num_qubits = value
        .get("numQubits")
        .and_then(|n| n.as_u64())
        .ok_or_else(|| anyhow!("state artifact of run '{run_id}' has no numQubits"))?
        as u32;
    let flat = value
        .get("amplitudes")
        .and_then(|a| a.as_array())
        .ok_or_else(|| anyhow!("state artifact of run '{run_id}' has no amplitudes"))?;
    if flat.len() % 2 != 0 || flat.len() != 2 * (1usize << num_qubits) {
        return Err(anyhow!(
            "state artifact of run '{run_id}' holds {} numbers, not the {} of {num_qubits} qubits",
            flat.len(),
            2 * (1usize << num_qubits)
        ));
    }
    let mut amplitudes = Vec::with_capacity(flat.len() / 2);
    for pair in flat.chunks_exact(2) {
        let re = pair[0]
            .as_f64()
            .ok_or_else(|| anyhow!("amplitude of run '{run_id}' is not a number"))?;
        let im = pair[1]
            .as_f64()
            .ok_or_else(|| anyhow!("amplitude of run '{run_id}' is not a number"))?;
        amplitudes.push(Complex64::new(re, im));
    }
    Ok(Some(StoredState {
        num_qubits,
        amplitudes,
    }))
}

/// Reads the stored evolution of a run back from the content store.
pub fn stored_keyframes(data_dir: &Path, sha256: &str) -> Result<Vec<StateKeyframe>> {
    keyframes::decode_bundle(&cas::read_blob(data_dir, sha256)?)
}

/// Supervises one run from `created` to its terminal state: queue for a slot,
/// run the blocking work, close the row and the stream. `cancel` is the token
/// the caller armed with [`arm`] before spawning this.
///
/// The row is closed by whichever of the two ends first - a cancel that lands
/// while the executor is between gates writes `cancelled`, and the executor's
/// own result cannot overwrite it, because `finish_run` only moves a row that
/// is still open.
pub async fn supervise(
    job: Job,
    cancel: CancellationToken,
    on_finished: impl FnOnce(&db::RunRecord) + Send + 'static,
) {
    let run_id = job.run_id.clone();
    let instance_id = job.instance_id.clone();
    let pool = job.pool.clone();
    let limit = job.settings.max_concurrent_core_runs;

    let _ = db::set_run_status(&pool, &run_id, "queued");

    let outcome = {
        let semaphore = slots(&instance_id, limit);
        // Queueing is where a cancel is cheapest: nothing has been allocated,
        // so a run cancelled while it waits for a slot never touches memory.
        // Only the QUEUE wait is raced against the token: once a permit is
        // held, the executor itself carries the cancel - it checks it between
        // gates and between shots, and stopping the blocking thread from out
        // here is not something the runtime can do.
        tokio::select! {
            permit = semaphore.acquire_owned() => match permit {
                Ok(permit) => {
                    let _ = db::set_run_status(&pool, &run_id, "running");
                    let cancel_for_task = cancel.clone();
                    let result =
                        tokio::task::spawn_blocking(move || execute(&job, &cancel_for_task)).await;
                    release_slot(&instance_id, permit);
                    match result {
                        Ok(outcome) => outcome,
                        Err(error) => Outcome::Failed(format!("run task failed: {error}")),
                    }
                }
                Err(error) => Outcome::Failed(format!("execution slots unavailable: {error}")),
            },
            _ = cancel.cancelled() => Outcome::Cancelled,
        }
    };

    let (status, error, metrics_json) = match outcome {
        Outcome::Finished(metrics) => ("succeeded", None, serde_json::to_string(&metrics).ok()),
        Outcome::Cancelled => ("cancelled", Some("cancelled by the user".to_string()), None),
        Outcome::Failed(message) => ("failed", Some(message), None),
    };
    let _ = db::finish_run(
        &pool,
        &run_id,
        status,
        error.as_deref(),
        metrics_json.as_deref(),
    );
    disarm(&run_id);
    match db::run_row(&pool, &run_id) {
        Ok(Some(row)) => on_finished(&row),
        // No row to end on: the project was deleted while the run executed (the
        // cascade takes its runs), or the read failed. The stream still has to
        // be closed here, because `on_finished` is the only other path that
        // ever closes it.
        Ok(None) | Err(_) => close_stream(&run_id, None, END_NOT_FOUND),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two Hadamards and no measurement: a circuit that HAS a state vector, so
    /// the state and probability outputs are defined for it.
    const PLUS: &str = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q;\nh q[0];\nh q[1];\n";

    fn pool() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("open mem");
        // The same pragma the laboratory's database runs with, so a test sees
        // the cascade that deletes a project's runs.
        conn.execute_batch("PRAGMA foreign_keys=ON;").expect("fk");
        db::migrate(&conn).expect("migrate");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn job(
        pool: &DbPool,
        dir: &tempfile::TempDir,
        run_id: &str,
        source: &str,
        options: SimulateOptions,
    ) -> Job {
        let parsed = circuit::parse(source, "").expect("parses");
        Job {
            instance_id: "tentaquant-testtest".to_string(),
            run_id: run_id.to_string(),
            cell_id: run_id.to_string(),
            circuit: parsed.circuit,
            options,
            settings: LabSettings::default(),
            data_dir: dir.path().to_path_buf(),
            pool: pool.clone(),
        }
    }

    fn insert_run(pool: &DbPool, run_id: &str, node_id: Option<&str>) -> db::RunRecord {
        db::create_run(
            pool,
            &db::NewRun {
                id: run_id.to_string(),
                project_id: None,
                notebook_id: None,
                cell_id: Some(run_id.to_string()),
                kind: "circuit".to_string(),
                target: "core:node-a".to_string(),
                node_id: node_id.map(str::to_string),
                user_id: "anna".to_string(),
                source_qasm: None,
            },
        )
        .expect("run row")
    }

    fn outcome_name(outcome: &Outcome) -> String {
        match outcome {
            Outcome::Finished(_) => "finished".to_string(),
            Outcome::Cancelled => "cancelled".to_string(),
            Outcome::Failed(why) => format!("failed: {why}"),
        }
    }

    /// Plan §4.1: one artefact, one front end, one set of numbers. The state
    /// output of a T1 run is read by exactly the same `tf-mime-output`
    /// renderer as the browser tier's, which takes `amplitudes` INTERLEAVED -
    /// `[re0, im0, re1, im1, ...]`, the layout `wasm.rs` hands it. A tier that
    /// wrote pairs instead would render as a table of NaN and nothing would
    /// report an error.
    #[test]
    fn the_state_output_is_the_interleaved_layout_the_browser_tier_uses() {
        let pool = pool();
        let dir = tempfile::tempdir().expect("dir");
        insert_run(&pool, "run-s", Some("node-a"));
        open_stream("run-s");
        let options = SimulateOptions {
            shots: 0,
            want_state: true,
            want_probabilities: true,
            method: "statevector".to_string(),
            ..SimulateOptions::default()
        };
        match execute(
            &job(&pool, &dir, "run-s", PLUS, options),
            &CancellationToken::new(),
        ) {
            Outcome::Finished(_) => {}
            other => panic!("run did not finish: {}", outcome_name(&other)),
        }

        let artifacts = artifacts_of(&pool, "run-s").expect("artifacts");
        let state: serde_json::Value = serde_json::from_str(
            artifacts
                .iter()
                .find(|a| a.mime == MIME_STATE)
                .expect("state output")
                .inline_json
                .as_deref()
                .expect("inline"),
        )
        .expect("json");
        assert_eq!(state["numQubits"], 2);
        let amplitudes = state["amplitudes"].as_array().expect("flat array");
        // Two qubits is four amplitudes, and every one of them is TWO numbers
        // in the same array - not four nested pairs.
        assert_eq!(amplitudes.len(), 8);
        assert!(amplitudes.iter().all(|value| value.is_f64()));
        for index in 0..4 {
            assert!((amplitudes[index * 2].as_f64().expect("re") - 0.5).abs() < 1e-12);
            assert_eq!(amplitudes[index * 2 + 1].as_f64().expect("im"), 0.0);
        }

        let probabilities: serde_json::Value = serde_json::from_str(
            artifacts
                .iter()
                .find(|a| a.mime == MIME_PROBS)
                .expect("probability output")
                .inline_json
                .as_deref()
                .expect("inline"),
        )
        .expect("json");
        let list = probabilities["probabilities"]
            .as_array()
            .expect("flat array");
        assert_eq!(list.len(), 4);
        assert!(list
            .iter()
            .all(|p| (p.as_f64().expect("probability") - 0.25).abs() < 1e-12));
    }
}
