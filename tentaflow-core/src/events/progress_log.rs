// ===== File: events/progress_log.rs - the flow engine's progress stream, written to the log =====
//
// §2.6. The engine already announces everything the timeline needs; nothing in
// this file measures anything. It subscribes to the `ProgressBroker` and turns
// the events a run publishes into `run_events` rows, so every duration the UI
// shows stays a DIFFERENCE BETWEEN EVENTS (invariant 5). No counter, no timer
// and no new emission point is added anywhere for it.
//
// **Provenance comes from the run, not from the event.** A `ProgressEvent`
// carries a node id and a status and nothing else - it is minted deep inside the
// executor where the only values in reach are ones a node can write. The
// dispatcher therefore binds the run's server-stamped `FlowRequestMeta` to the
// broadcast scope (`progress_broker::begin_run`) and this subscriber COPIES that
// binding onto every row. `envelope.meta` is never read here, so a model that
// writes `origin` into its own envelope changes nothing about what is stored
// (invariant 1).
//
// **The tail may be lost; nothing may be blocked.** The broadcast ring is
// bounded (`SCOPE_CHANNEL_CAPACITY`) and `publish` never waits, so a writer that
// falls behind makes the executor drop timeline events, not stall. A `Lagged`
// receiver logs the gap and continues: missing rows are a hole in a diagnostic
// tool, and inventing them would be worse than not having them (invariant 6).
// The audit copy does not travel this path at all - it is written inside the
// same transaction as its event by `store::append` and delivered by
// `audit_outbox`, which is at-least-once (§2.8).
//
// **`at_ms` is an EMISSION time and never a receipt time.** The stamp arrives
// with the event: `ProgressBroker::publish` takes it inside the emitter's own
// call and the ring carries it as `StampedProgressEvent`. Nothing on this side
// reads a clock, which is what makes the batching below free - a batch may be
// written a wakeup, or a whole blocking write, after the events in it happened,
// and the rows still say when they happened. Stamping at the broker rather than
// at each emit site keeps the emitters (executor, harness) clock-free, which is
// the same rule as invariant 5 one level up.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use dashmap::DashMap;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::broadcast::Receiver;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::auth::actor::ActorKind;
use crate::db::DbPool;
use crate::events::store::{self, BodyOmission, EventPayload, ResponseBody, RunEvent};
use crate::flow_engine::dispatcher::FlowOrigin;
use crate::flow_engine::dispatchers::ProgressEvent;
use crate::flow_engine::progress_broker::{
    global_broker, ProgressBroker, RunProvenance, StampedProgressEvent,
};
use crate::metrics::traffic::{self, TrafficKind};

/// How long a scope may go without a single event before its subscriber gives
/// up. A run parked on a slow tool or on `waiting_user` stays silent for
/// minutes, so this is deliberately far above any node's own budget; it exists
/// only so a scope nobody will ever publish to again cannot keep a task and a
/// broadcast channel alive for the life of the process.
const IDLE_TIMEOUT: Duration = Duration::from_secs(900);

/// Events written per transaction. After one event arrives, whatever else is
/// already queued behind it is drained and written together - a burst of node
/// starts costs one transaction instead of one per node, which is what keeps
/// the reader from lagging in the first place.
const BATCH_MAX: usize = 128;

/// Process-wide log, published by [`start`] from `events::init`.
static LOG: OnceLock<RunEventLog> = OnceLock::new();

/// The subscriber side of the event log: one task per active scope, all sharing
/// the events pool and one cancellation token.
#[derive(Clone)]
pub struct RunEventLog {
    inner: Arc<Inner>,
}

struct Inner {
    pool: DbPool,
    broker: Arc<ProgressBroker>,
    /// Scopes with a live subscriber. An entry is claimed before the task is
    /// spawned and removed by the task on its way out, so `attach` is
    /// idempotent for the whole life of a run.
    scopes: DashMap<String, ()>,
    cancel: CancellationToken,
}

impl RunEventLog {
    pub fn new(pool: DbPool, broker: Arc<ProgressBroker>) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                broker,
                scopes: DashMap::new(),
                cancel: CancellationToken::new(),
            }),
        }
    }

    /// Starts watching `scope` unless it is already watched, and reports
    /// whether a subscriber is watching it once this call returns.
    ///
    /// The answer is what `progress_broker::begin_run` needs: a subscriber owns
    /// the scope's provenance binding and releases it on its way out, so a
    /// `false` here means nobody will ever release it and the caller has to.
    ///
    /// The subscription is taken SYNCHRONOUSLY, before the task exists: the
    /// broker's `publish` is a no-op for a scope with no channel, so a receiver
    /// created inside the spawned task could miss the run's first events. The
    /// task then only owns the draining.
    pub fn attach(&self, scope: &str) -> bool {
        if scope.is_empty() || self.inner.cancel.is_cancelled() {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            // No runtime: a synchronous test context, not a real dispatch.
            return false;
        };
        if self.inner.scopes.insert(scope.to_string(), ()).is_some() {
            return true;
        }
        let rx = self.inner.broker.subscribe(scope);
        let log = self.clone();
        let scope = scope.to_string();
        handle.spawn(async move { log.watch(scope, rx).await });
        true
    }

    /// Stops every scope subscriber. The tasks settle on their next await, drop
    /// their receivers and release the provenance they were holding.
    pub fn stop(&self) {
        self.inner.cancel.cancel();
    }

    async fn watch(self, scope: String, mut rx: Receiver<StampedProgressEvent>) {
        let mut state = ScopeState::default();
        loop {
            let received = tokio::select! {
                _ = self.inner.cancel.cancelled() => break,
                r = tokio::time::timeout(IDLE_TIMEOUT, rx.recv()) => r,
            };
            let first = match received {
                Err(_elapsed) => break,
                Ok(Err(RecvError::Closed)) => break,
                Ok(Err(RecvError::Lagged(skipped))) => {
                    warn!(
                        scope = %scope,
                        skipped,
                        "event log fell behind the progress stream; timeline rows dropped"
                    );
                    continue;
                }
                Ok(Ok(event)) => event,
            };

            let mut batch = vec![first];
            while batch.len() < BATCH_MAX {
                match rx.try_recv() {
                    Ok(event) => batch.push(event),
                    Err(TryRecvError::Lagged(skipped)) => {
                        warn!(
                            scope = %scope,
                            skipped,
                            "event log fell behind the progress stream; timeline rows dropped"
                        );
                    }
                    Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break,
                }
            }

            // The provenance is read once per batch and not once per event: a
            // rebinding mid-batch would mean a new run started while these
            // events were queued, and the events in hand belong to the run that
            // was current when they were emitted.
            let Some(provenance) = self.inner.broker.run_provenance(&scope) else {
                debug!(scope = %scope, "progress events with no bound run; not stored");
                continue;
            };
            // Translating a batch packs step content (redaction, JSON, zstd,
            // base64 of up to 16 MiB a side), which must not run on the async
            // worker: it moves, with the scope's state, to the blocking pool
            // together with the write and comes back afterwards.
            let pool = self.inner.pool.clone();
            let moved = std::mem::take(&mut state);
            let work = tokio::task::spawn_blocking(move || {
                let mut state = moved;
                let rows = translate_batch(&mut state, &provenance, batch);
                let written = if rows.is_empty() {
                    Ok(())
                } else {
                    write_batch(&pool, rows)
                };
                (state, written)
            })
            .await;
            match work {
                Ok((returned, written)) => {
                    state = returned;
                    if let Err(error) = written {
                        warn!(scope = %scope, %error, "event log write failed; timeline rows lost")
                    }
                }
                Err(error) => {
                    warn!(scope = %scope, %error, "event log writer panicked")
                }
            }
        }

        self.inner.scopes.remove(&scope);
        self.inner.broker.release_run_provenance(&scope);
    }
}

/// Turns one batch of events into rows. The provenance is read once per batch:
/// a rebinding mid-batch would mean a new run started while these events were
/// queued, and the events in hand belong to the run that was current when they
/// were emitted.
fn translate_batch(
    state: &mut ScopeState,
    provenance: &RunProvenance,
    batch: Vec<StampedProgressEvent>,
) -> Vec<RunEvent> {
    let mut rows: Vec<RunEvent> = Vec::with_capacity(batch.len());
    // The end of the run this subscriber was last writing, read after the scope
    // was rebound to the next run: written under the run it names, not under the
    // one bound now.
    let mut current = Vec::with_capacity(batch.len());
    for stamped in batch {
        let previous = match &stamped.event {
            ProgressEvent::RunFinished { run_id, .. }
                if *run_id != provenance.run_id
                    && state.run_id.as_deref() == Some(run_id.as_str()) =>
            {
                state.bound.clone()
            }
            _ => None,
        };
        match previous {
            Some(previous) => state.translate(&previous, stamped.at_ms, stamped.event, &mut rows),
            None => current.push(stamped),
        }
    }
    state.retarget(provenance);
    for stamped in current {
        state.translate(provenance, stamped.at_ms, stamped.event, &mut rows);
    }
    rows
}

/// Writes a batch in ONE immediate transaction. `store::append_in_tx` still
/// allocates each `seq` inside it, so the batch does not weaken invariant 2 -
/// it only saves the per-event commit.
fn write_batch(pool: &DbPool, rows: Vec<RunEvent>) -> anyhow::Result<()> {
    let mut conn = pool
        .write()
        .map_err(|e| anyhow::anyhow!("events db write: {e}"))?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for row in rows {
        store::append_in_tx(&tx, row)?;
    }
    tx.commit()?;
    Ok(())
}

/// What one scope's subscriber remembers between events.
#[derive(Default)]
struct ModelFacts {
    requested: Option<String>,
    served: Option<String>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

#[derive(Default)]
struct ActiveStep {
    node: String,
    kind: String,
    started: Option<i64>,
    streamed: bool,
    sizes: Option<(usize, usize, bool)>,
    model: ModelFacts,
    failure: Option<String>,
}

#[derive(Default)]
struct ScopeState {
    run_id: Option<String>,
    /// Whether this run's `request_started` row has been written. The engine
    /// announces no "run began" event, so the opening of a run is read off the
    /// first node it starts - see [`ScopeState::translate`].
    request_opened: bool,
    /// Emission instant of this run's `request_started` row; the far end of the
    /// duration `request_finished` reports. `None` when the run closed without
    /// a node ever starting.
    opened_at_ms: Option<i64>,
    /// Whether the run's `request_finished` row was produced. A run has exactly
    /// one end, so a second `RunFinished` for the same run is dropped.
    request_closed: bool,
    /// The provenance the current run was bound with, kept so that an end event
    /// of this run that is read after the scope moved on to the next run is
    /// still written under its own run.
    bound: Option<RunProvenance>,
    // The same adapter may execute concurrently in many instances of a subflow.
    calls: HashMap<String, ActiveStep>,
}

/// Builds one timeline row from the run's provenance. The provenance is COPIED
/// wholesale - nothing here derives an origin, an actor or a tenant from the
/// event, which is what keeps a model that writes `origin` into its own
/// envelope unable to move a row (invariant 1).
fn row(
    provenance: &RunProvenance,
    at_ms: i64,
    payload: EventPayload,
    node_id: Option<String>,
    call_id: Option<String>,
) -> RunEvent {
    RunEvent {
        run_id: provenance.run_id.clone(),
        at_ms,
        origin: provenance.origin,
        actor_kind: provenance.actor_kind,
        actor_id: provenance.actor_id.clone(),
        actor_user_id: provenance.actor_user_id.clone(),
        correlation_id: provenance.correlation_id.clone(),
        session_id: provenance.session_id.clone(),
        node_id,
        call_id,
        // A progress event has no natural key: two `first_token`s of two
        // steps are two facts, not a retry of one. Deduplication is for
        // callers that can replay a write, and this one cannot.
        idempotency_key: None,
        org_id: provenance.org_id.clone(),
        payload,
    }
}

/// The statistics key of a step: its node id in the flow's definition. A node
/// that runs more than once, or per fragment, reports `<node>/<kind>#<n>` with
/// a counter of the call, and every call would be a key of its own.
fn step_key(node_id: &str) -> &str {
    node_id.split_once('#').map_or(node_id, |(node, _)| node)
}

impl ScopeState {
    /// Clears per-run memory when the scope moves on to a different run. A
    /// session scope carries one run after another, and a node id from the
    /// previous one says nothing about this one.
    fn retarget(&mut self, provenance: &RunProvenance) {
        if self.run_id.as_deref() != Some(provenance.run_id.as_str()) {
            self.run_id = Some(provenance.run_id.clone());
            self.bound = Some(provenance.clone());
            self.request_opened = false;
            self.opened_at_ms = None;
            self.request_closed = false;
            self.calls.clear();
        }
    }

    fn open_request(&mut self, provenance: &RunProvenance, at_ms: i64, out: &mut Vec<RunEvent>) {
        self.request_opened = true;
        out.push(row(
            provenance,
            at_ms,
            EventPayload::RequestStarted {
                model: provenance.descriptor.model.clone(),
                flow_id: provenance.descriptor.flow_id.clone(),
                service_type: provenance.descriptor.service_type.clone(),
                modality: provenance.descriptor.modality.clone(),
                bus_source: provenance.bus_source.clone(),
                repeats: provenance.repeats.clone(),
            },
            None,
            None,
        ));
    }

    /// Counts one finished step (flow node) in the traffic statistics, under
    /// (flow, node id, the topics of the definition that ran - see
    /// `CompiledFlow::stats_binding`; none for a run whose descriptor names no
    /// definition, which only an org admin reading every topic then sees). The
    /// size is what the node reported it received and
    /// returned, so a node that reports no content has none; a run that is not
    /// a flow (a direct capability call) has no key and is not counted. A step
    /// the executor skipped did not run and is not counted either. Taken
    /// before `push_step_io`, which drops the content of a bus run.
    fn note_step(step: &ActiveStep, provenance: &RunProvenance, at_ms: i64, status: &str) {
        let started = step.started;
        let node_id = &step.node;
        if status == "skipped" || !traffic::enabled() {
            return;
        }
        let Some(flow_id) = provenance.descriptor.flow_id.as_deref() else {
            return;
        };
        let cell = traffic::recorder().cell(
            TrafficKind::Step,
            "",
            provenance
                .org_id
                .as_deref()
                .unwrap_or(crate::services::org::DEFAULT_ORG_ID),
            &match provenance.descriptor.flow_binding.as_deref() {
                Some(binding) => traffic::subject(&[flow_id, step_key(node_id), binding]),
                None => traffic::subject(&[flow_id, step_key(node_id)]),
            },
        );
        let reported = step.sizes.map(|(input, output, _)| (input + output) as u64);
        if let Some(bytes) = reported {
            cell.record_size(bytes);
        }
        let dur_us =
            started.map(|started| u64::try_from(at_ms.saturating_sub(started)).unwrap_or(0) * 1000);
        cell.record_call(0, reported.unwrap_or(0), dur_us, status == "error");
    }

    fn push_step_io(
        step: ActiveStep,
        provenance: &RunProvenance,
        at_ms: i64,
        call_id: String,
        out: &mut Vec<RunEvent>,
    ) {
        let facts = step.model;
        let Some((input, output, truncated)) = step.sizes else {
            return;
        };
        if provenance.origin == crate::flow_engine::dispatcher::FlowOrigin::Bus {
            return;
        }
        out.push(row(
            provenance,
            at_ms,
            EventPayload::StepIo {
                z: String::new(),
                metadata_only: true,
                input_bytes: input as u64,
                output_bytes: output as u64,
                truncated,
                model: facts.requested,
                served_model: facts.served,
                prompt_tokens: facts.prompt_tokens,
                completion_tokens: facts.completion_tokens,
            },
            Some(step.node),
            Some(call_id),
        ));
    }

    /// Maps one engine event onto timeline rows, appending them to `out`. Most
    /// events produce one row; two produce a second, and several produce none.
    ///
    /// **`request_started` is the first node of the run starting.** The engine
    /// announces no opening of a run, but it does not have to:
    /// `progress_broker::begin_run` binds the provenance and attaches this
    /// subscriber BEFORE the engine touches the first node, so the first
    /// `NodeStarted` under a fresh binding is the earliest instant of that run
    /// this side can observe, and nothing of the run precedes it. Its four
    /// descriptors are COPIED from the run's `RunDescriptor`, minted by the
    /// dispatcher in the same call that bound the provenance: this is the "which
    /// model" half of the question the audit mirror exists to answer, and the
    /// stream carries none of it. A descriptor field the dispatcher left empty
    /// stays empty here - a run reached by flow id was resolved from no model
    /// key, and a direct capability call ran no flow - because a borrowed value
    /// in an audit row is worse than an absent one (invariant 6).
    ///
    /// **`assistant_message` is a streaming node finishing.** A node that
    /// produced a `FirstToken` was generating the answer, so its `NodeFinished`
    /// is the instant that answer completed - which is exactly the far end of
    /// §2.7's decode time. The BODY is not in the stream and is stored as
    /// `BodyOmission::NotCarried` rather than as an empty string; a node that
    /// failed closes as `error` and gets no message row at all, because a
    /// message that never completed has no completion instant.
    ///
    /// **`request_finished` is `RunFinished`.** The executor announces the end
    /// of a top-level run; the duration is this instant minus the
    /// `request_started` instant seen by this subscriber (invariant 5), and the
    /// row has no payload beyond the status, so it is safe for every origin.
    ///
    /// The variants deliberately dropped are `MapElement`, `ToolsUnavailable`, `Compaction`,
    /// `ChildSpawned`, `ChildFinished`, `RouterDecision`, `UserQuestion`,
    /// `PermissionRequest` and `InteractionResolved` - recording them would mean
    /// inventing a kind, and folding them into `step_*` would make step counts
    /// and step durations mean two different things at once.
    fn translate(
        &mut self,
        provenance: &RunProvenance,
        at_ms: i64,
        event: ProgressEvent,
        out: &mut Vec<RunEvent>,
    ) {
        match event {
            ProgressEvent::NodeStarted { node_id, node_type, invocation } => {
                if !self.request_opened {
                    self.opened_at_ms = Some(at_ms);
                    self.open_request(provenance, at_ms, out);
                }
                self.calls.insert(invocation.id.clone(), ActiveStep {
                    node: node_id.clone(),
                    kind: node_type.clone(),
                    started: Some(at_ms),
                    ..Default::default()
                });
                out.push(row(
                    provenance,
                    at_ms,
                    EventPayload::StepStart { step: node_type, parent_call_id: invocation.parent },
                    Some(node_id),
                    Some(invocation.id),
                ));
            }
            ProgressEvent::NodeFinished { node_id, call_id, status } => {
                let mut step = self.calls.remove(&call_id).filter(|step|step.node == node_id)
                    .unwrap_or_else(||ActiveStep { node: node_id.clone(), ..Default::default() });
                Self::note_step(&step, provenance, at_ms, &status);
                let kind = std::mem::take(&mut step.kind);
                let payload = if status == "error" {
                    EventPayload::Error { stage: kind, message: step.failure.take().unwrap_or(status) }
                } else {
                    if step.streamed {
                        out.push(row(provenance, at_ms, EventPayload::AssistantMessage {
                            body: ResponseBody::Omitted(BodyOmission::NotCarried),
                            tokens: step.model.completion_tokens,
                        }, Some(node_id.clone()), Some(call_id.clone())));
                    }
                    EventPayload::StepEnd { step: kind, status }
                };
                out.push(row(provenance, at_ms, payload, Some(node_id), Some(call_id.clone())));
                Self::push_step_io(step, provenance, at_ms, call_id, out);
            }
            ProgressEvent::NodeIo { node_id, call_id, input, output } => {
                let Some(step) = self.calls.get_mut(&call_id).filter(|step| step.node == node_id) else { return };
                let sizes = step.sizes.get_or_insert_with(Default::default);
                if let Some(input) = input {
                    sizes.0 = input.len();
                    sizes.2 |= crate::events::step_io::was_cut(&input);
                }
                if let Some(output) = output {
                    sizes.1 = output.len();
                    sizes.2 |= crate::events::step_io::was_cut(&output);
                }
            }
            ProgressEvent::NodeModel { node_id, call_id, requested, served, prompt_tokens, completion_tokens } => {
                let Some(step) = self.calls.get_mut(&call_id).filter(|step| step.node == node_id) else { return };
                let slot = &mut step.model;
                slot.requested = requested.or(slot.requested.take());
                slot.served = served.or(slot.served.take());
                slot.prompt_tokens = prompt_tokens.or(slot.prompt_tokens);
                slot.completion_tokens = completion_tokens.or(slot.completion_tokens);
            }
            ProgressEvent::FirstToken { node_id, call_id } => {
                let Some(step) = self.calls.get_mut(&call_id).filter(|step| step.node == node_id) else { return };
                if step.streamed { return; }
                step.streamed = true;
                out.push(row(provenance, at_ms, EventPayload::FirstToken {}, Some(node_id), Some(call_id)));
            }
            ProgressEvent::IterationStarted { node_id, n, invocation, .. } => {
                out.push(row(provenance, at_ms, EventPayload::TurnStart {
                    turn: n, parent_call_id: invocation.parent
                }, Some(node_id), Some(invocation.id)));
            }
            ProgressEvent::IterationFinished { node_id, n, call_id, status } => {
                out.push(row(provenance, at_ms, EventPayload::TurnEnd { turn: n, status }, Some(node_id), Some(call_id)));
            }
            ProgressEvent::ToolIo { .. } => {}
            ProgressEvent::ToolCallStarted { invocation, name, .. } => {
                out.push(row(provenance, at_ms, EventPayload::ToolCall {
                    name, arguments: Default::default(), parent_call_id: invocation.parent
                }, None, Some(invocation.id)));
            }
            ProgressEvent::ToolCallFinished { invocation_id, status, .. } => {
                out.push(row(provenance, at_ms, EventPayload::ToolResult {
                    ok: status == "ok", summary: status,
                }, None, Some(invocation_id)));
            }
            ProgressEvent::RunFinished { run_id, status } => {
                // An end for a run that is not the one being written would
                // close the wrong request.
                if run_id != provenance.run_id || self.request_closed {
                    return;
                }
                self.request_closed = true;
                // A run that ends with a node still open (cancelled, timed out,
                // client gone) keeps what that node had already reported: the
                // prompt it was given is the part worth having. Written before
                // the end row, so the run still closes on its last row.
                let mut open: Vec<_> = self.calls.drain().collect();
                open.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                for (id, step) in open {
                    Self::push_step_io(step, provenance, at_ms, id, out);
                }
                let duration_ms = self
                    .opened_at_ms
                    .map(|opened| u64::try_from(at_ms.saturating_sub(opened)).unwrap_or(0));
                // The opening row alone says which question a run repeats, so a
                // repeat stopped before its first node still has one.
                if !self.request_opened && provenance.repeats.is_some() {
                    self.open_request(provenance, at_ms, out);
                }
                out.push(row(
                    provenance,
                    at_ms,
                    EventPayload::RequestFinished {
                        status,
                        duration_ms,
                    },
                    None,
                    None,
                ));
            }
            ProgressEvent::NodeFailed { node_id, call_id, reason } => {
                if let Some(step) = self.calls.get_mut(&call_id).filter(|step|step.node == node_id) {
                    step.failure = Some(reason);
                }
            }
            ProgressEvent::MapElement { .. }
            | ProgressEvent::ToolsUnavailable { .. }
            | ProgressEvent::Compaction { .. }
            | ProgressEvent::ChildSpawned { .. }
            | ProgressEvent::ChildFinished { .. }
            | ProgressEvent::RouterDecision { .. }
            | ProgressEvent::UserQuestion { .. }
            | ProgressEvent::PermissionRequest { .. }
            | ProgressEvent::InteractionResolved { .. } => {}
        }
    }
}

/// Ends the runs the previous process left without an end: nothing is left that
/// could announce it, and a repeat of a question of the chat would wait beside an
/// execution that never finishes. Called before this process can start a run, so
/// every open one is of the process before.
///
/// A question whose answer is in the conversation was answered; any other run was
/// cut off.
pub(super) fn close_interrupted(main_db: &DbPool, pool: &DbPool) -> anyhow::Result<usize> {
    use crate::db::repository;
    let mut runs = repository::conversation_turn_runs(main_db)?;
    // After the questions, which may be flows as well and know more of their end.
    let flows = repository::close_interrupted_flow_executions(main_db)?;
    runs.extend(flows.into_iter().map(|run_id| (run_id, false)));
    let mut closed = 0;
    for (run_id, answered) in runs {
        // The end is stamped with the last thing the run is known to have done, not
        // with the restart, and it states no duration.
        let (last, ended): (Option<i64>, Option<bool>) = pool
            .read()
            .map_err(|e| anyhow::anyhow!("events db read: {e}"))?
            .query_row(
                "SELECT max(at_ms), max(kind = 'request_finished')
                 FROM run_events WHERE run_id = ?1",
                [&run_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
        let (Some(at_ms), Some(false)) = (last, ended) else {
            continue;
        };
        let Some(first) = store::read_run_headers(pool, &run_id, 0, 1)?.pop() else {
            continue;
        };
        let (Some(origin), Some(actor_kind)) = (
            FlowOrigin::parse(&first.origin),
            ActorKind::parse(&first.actor_kind),
        ) else {
            continue;
        };
        let status = if answered { "completed" } else { "failed" };
        store::append(
            pool,
            RunEvent {
                run_id,
                at_ms,
                origin,
                actor_kind,
                actor_id: first.actor_id,
                actor_user_id: first.actor_user_id,
                correlation_id: first.correlation_id,
                session_id: first.session_id,
                node_id: None,
                call_id: None,
                idempotency_key: None,
                org_id: first.org_id,
                payload: EventPayload::RequestFinished {
                    status: status.to_string(),
                    duration_ms: None,
                },
            },
        )?;
        closed += 1;
    }
    Ok(closed)
}

/// Publishes the process-wide log. Called by `events::init`, alongside the
/// audit-outbox loop and the retention sweep, so the store and the thing that
/// fills it start from the same place.
pub fn start(pool: DbPool) {
    let _ = LOG.set(RunEventLog::new(pool, global_broker()));
}

/// Starts watching a broadcast scope, reporting whether anything is watching it
/// afterwards. Called by `progress_broker::begin_run`, which releases the
/// scope's provenance binding on `false`. Answers `false` before `start`, which
/// is what a headless build or a unit test that never opened `events.db` gets.
pub fn attach_scope(scope: &str) -> bool {
    match LOG.get() {
        Some(log) => log.attach(scope),
        None => false,
    }
}

/// Stops every scope subscriber of the process-wide log. The counterpart of
/// [`start`] for a clean shutdown, called from `tentaflow`'s shutdown path
/// immediately before `events::db::checkpoint_wal` so no subscriber is still
/// appending while the WAL is being truncated.
pub fn stop() {
    if let Some(log) = LOG.get() {
        log.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::store::{read_run, StoredEvent};
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin, FlowRequestMeta};
    use crate::flow_engine::dispatchers::ProgressSink;
    use crate::flow_engine::progress_broker::{BrokerProgressSink, RunDescriptor};

    const SCOPE: &str = "scope-under-test";

    /// The shape `try_dispatch` binds: a run resolved from the
    /// `{model}:{service_type}:{modality}` key onto a user-defined flow, so all
    /// four descriptors are facts the dispatcher held.
    fn descriptor() -> RunDescriptor {
        RunDescriptor::resolved("qwen3-8b", "llm", "text")
            .with_flow("flow-42")
            .with_binding(std::sync::Arc::from(BINDING))
    }

    /// The topics of the definition of "flow-42" that ran.
    const BINDING: &str = r#"{"inst":["orders"]}"#;

    fn provenance(run_id: &str) -> RunProvenance {
        provenance_with(run_id, descriptor())
    }

    /// The same principal running something else - the shape a second dispatch
    /// under one session scope produces.
    fn provenance_with(run_id: &str, descriptor: RunDescriptor) -> RunProvenance {
        let mut meta = FlowRequestMeta::new(
            run_id,
            FlowOrigin::Api,
            FlowActor::api_key("key-42", Some("user-7".into())),
        );
        meta.org_id = Some("org-3".into());
        meta.correlation_id = Some("corr-1".into());
        meta.session_id = Some(SCOPE.into());
        RunProvenance::from_meta(&meta, descriptor)
    }

    /// A DIFFERENT principal naming the SAME run - the one shape that could put
    /// two owners on one run's rows.
    fn foreign_provenance(run_id: &str) -> RunProvenance {
        let mut meta = FlowRequestMeta::new(
            run_id,
            FlowOrigin::Chat,
            FlowActor::user("user-99".to_string()),
        );
        meta.org_id = Some("org-9".into());
        meta.session_id = Some(SCOPE.into());
        RunProvenance::from_meta(&meta, descriptor())
    }

    /// Wires a broker, a sink and a log over a fresh events database and starts
    /// watching one scope - the same order `begin_run` uses in production.
    struct Harness {
        _dir: tempfile::TempDir,
        pool: DbPool,
        broker: Arc<ProgressBroker>,
        sink: BrokerProgressSink,
        log: RunEventLog,
    }

    impl Harness {
        fn start(run_id: &str) -> Self {
            Self::start_with(provenance(run_id))
        }

        fn start_with(provenance: RunProvenance) -> Self {
            let (dir, pool) = crate::events::test_support::events_db();
            let broker = Arc::new(ProgressBroker::new());
            broker.bind_run_provenance(SCOPE, provenance);
            let log = RunEventLog::new(
                pool.clone(),
                broker.clone(),
            );
            log.attach(SCOPE);
            Self {
                _dir: dir,
                pool,
                sink: BrokerProgressSink::new(broker.clone()),
                broker,
                log,
            }
        }

        fn emit(&self, event: ProgressEvent) {
            self.sink.emit(SCOPE, event);
        }

        /// Waits until the log holds at least `count` rows for `run_id`, then
        /// returns them. Polling rather than sleeping a fixed time: the writer
        /// is a task, and a fixed sleep is either flaky or slow.
        async fn rows(&self, run_id: &str, count: usize) -> Vec<StoredEvent> {
            for _ in 0..200 {
                let rows = read_run(&self.pool, run_id, 0, 1000).expect("read run");
                if rows.len() >= count {
                    return rows;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("timed out waiting for {count} rows of run {run_id}");
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.log.stop();
        }
    }

    /// The process that ran a question is gone, so nothing else would ever end its run.
    #[test]
    fn a_question_the_previous_process_left_running_ends_once_as_what_it_became() {
        use crate::db::models::{ConversationOwner, NewConversationMessage};
        use crate::db::repository;
        use crate::flow_engine::chat_turn::ChatTurn;

        let (_dir, pool) = crate::events::test_support::events_db();
        let main = crate::events::test_support::main_db();
        let owner = ConversationOwner::user("org-9", "user-99");
        let reader = CancellationToken::new();
        for run in ["cut", "answered", "ended", "no question"] {
            let provenance = foreign_provenance(run);
            let mut rows = Vec::new();
            ScopeState::default().open_request(&provenance, 5, &mut rows);
            if run == "ended" {
                let payload = EventPayload::RequestFinished {
                    status: "cancelled".into(),
                    duration_ms: Some(2),
                };
                rows.push(row(&provenance, 7, payload, None, None));
            }
            for event in rows {
                store::append(&pool, event).unwrap();
            }
            if run != "no question" {
                let turn = ChatTurn::for_test(run, run);
                repository::start_conversation_turn(&main, &owner, run, &turn, None, None, &reader)
                    .unwrap()
                    .unwrap();
            }
        }
        let answer = NewConversationMessage {
            role: "assistant",
            content: Some("answer"),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
            payload_ref: None,
            payload_kind: None,
            node_id: None,
            document_access: None,
        };
        let turn = ChatTurn::for_test("answered", "answered");
        repository::insert_conversation_messages(
            &main,
            &owner,
            "answered",
            &[answer],
            Some(&turn),
            &reader,
        )
        .unwrap();

        assert_eq!(close_interrupted(&main, &pool).unwrap(), 2);
        assert_eq!(close_interrupted(&main, &pool).unwrap(), 0);
        for (run, end) in [
            ("cut", Some(("failed", None, 5))),
            ("answered", Some(("completed", None, 5))),
            ("ended", Some(("cancelled", Some(2), 7))),
            ("no question", None),
        ] {
            let rows = read_run(&pool, run, 0, 10).unwrap();
            let found = rows.iter().find_map(|event| match &event.payload {
                EventPayload::RequestFinished {
                    status,
                    duration_ms,
                } => Some((status.as_str(), *duration_ms, event.at_ms)),
                _ => None,
            });
            assert_eq!(found, end, "{run}");
        }
    }

    /// Regression: only the runs of the chat were ended, so a flow cut off by a stop
    /// went on for ever.
    #[test]
    fn a_flow_the_previous_process_left_running_ends_once() {
        use crate::db::repository;

        let (_dir, pool) = crate::events::test_support::events_db();
        let main = crate::events::test_support::main_db();
        let mut rows = Vec::new();
        ScopeState::default().open_request(&foreign_provenance("cut"), 5, &mut rows);
        for event in rows {
            store::append(&pool, event).unwrap();
        }
        main.write()
            .unwrap()
            .execute_batch(
                "INSERT INTO flows (id, name, flow_json) VALUES ('f', 'f', '{}');
                 INSERT INTO flow_executions (flow_id, request_id, status)
                 VALUES ('f', 'cut', 'running'), ('f', 'done', 'completed');",
            )
            .unwrap();

        assert_eq!(close_interrupted(&main, &pool).unwrap(), 1);
        assert_eq!(close_interrupted(&main, &pool).unwrap(), 0);
        let ended = read_run(&pool, "cut", 0, 10).unwrap().pop().unwrap();
        assert!(matches!(
            ended.payload,
            EventPayload::RequestFinished { ref status, .. } if status == "failed"
        ));
        let mut runs = repository::list_flow_executions_for_flow(&main, "f", 10).unwrap();
        runs.sort_by_key(|run| run.id);
        let statuses: Vec<_> = runs.iter().map(|run| run.status.as_deref()).collect();
        assert_eq!(statuses, [Some("error"), Some("completed")]);
    }

    #[test]
    fn interleaved_calls_keep_their_own_boundaries_and_discard_free_text() {
        use crate::flow_engine::dispatchers::progress::StepInvocation;
        let provenance = provenance("run-interleaved");
        let mut state = ScopeState::default();
        state.retarget(&provenance);
        let mut rows = vec![];
        let mut emit = |event| state.translate(&provenance, 42, event, &mut rows);
        for (node, call) in [("a","first"), ("a","parallel")] {
            emit(ProgressEvent::NodeStarted {
                node_id:node.into(),node_type:"llm".into(),
                invocation: StepInvocation { id:call.into(),parent:None },
            });
            emit(ProgressEvent::FirstToken{call_id:call.into(),node_id:node.into()});
            emit(ProgressEvent::NodeModel{call_id:call.into(),node_id:node.into(),requested:Some(format!("model-{call}")),served:None,prompt_tokens:None,completion_tokens:None});
        }
        for (node,call) in [("a","parallel"),("a","first")] {
            emit(ProgressEvent::NodeIo{call_id:call.into(),
                node_id:node.into(),input:Some("Alice Doe".into()),output:Some("Alice".into()),
            });
            emit(ProgressEvent::NodeFinished{call_id:call.into(),node_id:node.into(),status:"ok".into()});
        }
        for (node, call) in [("a","first"), ("a","parallel")] {
            let owned: Vec<_> = rows.iter().filter(|e|e.node_id.as_deref()==Some(node)&&e.call_id.as_deref()==Some(call)).collect();
            assert_eq!(owned.len(),5);
            assert!(owned.iter().all(|e| e.call_id.as_deref()==Some(call)));
            assert!(matches!(&owned[4].payload,EventPayload::StepIo {
                z,input_bytes:9,output_bytes:5,metadata_only:true,model:Some(model),..
            } if z.is_empty() && *model==format!("model-{call}")));
            assert!(!owned.iter().any(|e|serde_json::to_string(&e.payload).unwrap().contains("Alice")));
        }
    }

    /// §2.5 / invariant 1 - every stored row carries the provenance the SERVER
    /// minted for the run. The forged strings travelling inside the event
    /// payload land in the payload and nowhere else.
    #[tokio::test]
    async fn stored_provenance_is_the_server_stamp_and_payloads_cannot_move_it() {
        let h = Harness::start("run-prov");
        h.emit(ProgressEvent::ToolCallStarted {
            invocation: crate::flow_engine::dispatchers::progress::StepInvocation{id:"c1".into(),parent:None},
            call_id: "provider-generated".into(),
            name: r#"{"origin":"chat","actor_id":"root","org_id":"org-evil"}"#.into(),
        });
        let rows = h.rows("run-prov", 1).await;
        let row = &rows[0];
        assert_eq!(row.origin, "api");
        assert_eq!(row.actor_kind, "api_key");
        assert_eq!(row.actor_id.as_deref(), Some("key-42"));
        assert_eq!(row.actor_user_id.as_deref(), Some("user-7"));
        assert_eq!(row.org_id.as_deref(), Some("org-3"));
        assert_eq!(row.correlation_id.as_deref(), Some("corr-1"));
        assert_eq!(row.session_id.as_deref(), Some(SCOPE));
        assert_eq!(row.call_id.as_deref(), Some("c1"));
        match &row.payload {
            EventPayload::ToolCall { name, .. } => assert!(
                name.contains("org-evil"),
                "the forged text stays data in the payload: {name}"
            ),
            other => panic!("expected a tool_call payload, got {other:?}"),
        }
    }

    /// The id a node reports carries the counter of its call (`blk/ner#3.1`):
    /// the calls of one node are one key, not one key per call, and a step the
    /// executor skipped did not run, so it is no call at all.
    #[tokio::test]
    async fn steps_are_counted_per_node_of_the_flow_and_a_skipped_one_not_at_all() {
        let h = Harness::start("run-steps");
        for (node, status) in [
            ("blk/ner#0.0", "ok"),
            ("blk/ner#1.0", "error"),
            ("never-ran", "skipped"),
        ] {
            let invocation = crate::flow_engine::dispatchers::progress::StepInvocation::new();
            h.emit(ProgressEvent::NodeStarted {
                invocation: invocation.clone(),
                node_id: node.into(),
                node_type: "llm".into(),
            });
            h.emit(ProgressEvent::NodeFinished {
                call_id: invocation.id,
                node_id: node.into(),
                status: status.into(),
            });
        }
        h.rows("run-steps", 7).await;

        // The recorder is the process's: other tests of this module leave keys
        // of the same flow in it, so only this test's node ids are looked at.
        let ours: Vec<_> = traffic::recorder()
            .snapshot()
            .into_iter()
            .filter(|(key, _)| {
                key.kind == TrafficKind::Step
                    && key.org_id == "org-3"
                    && (key.subject.contains("blk/") || key.subject.contains("never-ran"))
            })
            .collect();
        assert_eq!(ours.len(), 1, "{ours:?}");
        // Bound to the topics of the definition that ran, not to whatever the
        // flow reads when somebody looks.
        assert_eq!(
            ours[0].0.subject,
            format!("flow-42\u{1f}blk/ner\u{1f}{BINDING}")
        );
        let sample = &ours[0].1;
        assert_eq!((sample.calls, sample.errors), (2, 1));
        assert_eq!(sample.dur_hist.total(), 2);
    }

    /// A second run under the SAME session scope is stored under its own run id,
    /// and does not inherit the first run's remembered node types. This is the
    /// LEGITIMATE rebinding - one principal's session carrying one run after
    /// another. A rebinding by a different principal is refused by the broker
    /// (`a_foreign_principal_cannot_repoint_a_live_scope`).
    #[tokio::test]
    async fn rebinding_a_scope_moves_later_events_onto_the_new_run() {
        let h = Harness::start("run-first");
        let invocation = crate::flow_engine::dispatchers::progress::StepInvocation::new();
        h.emit(ProgressEvent::NodeStarted {
            invocation: invocation.clone(),
            node_id: "n".into(),
            node_type: "llm".into(),
        });
        h.rows("run-first", 2).await;

        h.broker
            .bind_run_provenance(SCOPE, provenance("run-second"));
        h.emit(ProgressEvent::NodeFinished {
            call_id: invocation.id,
            node_id: "n".into(),
            status: "ok".into(),
        });
        let rows = h.rows("run-second", 1).await;
        assert_eq!(rows.len(), 1);
        match &rows[0].payload {
            EventPayload::StepEnd { step, .. } => assert!(
                step.is_empty(),
                "a node type learnt in another run must not be reused: {step:?}"
            ),
            other => panic!("expected a step_end payload, got {other:?}"),
        }
    }

    /// THE INVARIANT THAT KEEPS THE TWO OWNERSHIP MODELS FROM DIVERGING.
    ///
    /// The Events browser decides visibility twice over the same table, and the
    /// two decisions are not the same shape: `browse` restricts per ROW
    /// (`actor_user_id = ?`), while the per-run read decides per RUN from the
    /// lowest-`seq` row (`store::run_actor_user_id`). They agree only while a
    /// run cannot carry two different `actor_user_id` values - if one could, the
    /// first row's owner would read the whole timeline INCLUDING another
    /// principal's rows, which `browse` would have hidden.
    ///
    /// This file is where such a run would have to be born: `write_batch` is the
    /// only production writer of `run_events`, and `row()` stamps every column
    /// from the scope's `RunProvenance`. So the invariant is enforced one level
    /// up, by `ProgressBroker::bind_run_provenance`: a scope already running
    /// under one principal cannot be rebound to another. It goes
    /// `ScopeProvenance::Contested`, `run_provenance` answers `None`, and this
    /// subscriber stores NOTHING further - a hole in a diagnostic log rather
    /// than a row filed under the wrong actor.
    ///
    /// The rebinding here keeps the run id deliberately: `rebinding_a_scope_
    /// moves_later_events_onto_the_new_run` covers the same-principal case that
    /// changes it, and a foreign rebinding that also changed the id would prove
    /// nothing about a SHARED run.
    #[tokio::test]
    async fn a_second_principal_cannot_add_rows_to_a_live_run() {
        let h = Harness::start("run-shared");
        let invocation = crate::flow_engine::dispatchers::progress::StepInvocation::new();
        h.emit(ProgressEvent::NodeStarted {
            invocation: invocation.clone(),
            node_id: "n".into(),
            node_type: "llm".into(),
        });
        h.rows("run-shared", 2).await;
        // A positive control taken moments before the rebinding: the subscriber
        // is provably still draining, so "no new row" below cannot be a task
        // that had already stopped.
        h.emit(ProgressEvent::FirstToken {
            call_id: invocation.id.clone(),
            node_id: "n".into(),
        });
        let before = h.rows("run-shared", 3).await;
        assert_eq!(before.len(), 3);

        h.broker
            .bind_run_provenance(SCOPE, foreign_provenance("run-shared"));
        h.emit(ProgressEvent::NodeFinished {
            call_id: invocation.id,
            node_id: "n".into(),
            status: "ok".into(),
        });
        // A contested scope stores nothing, so there is no row to wait FOR;
        // the only honest wait is a bounded one that must expire.
        tokio::time::sleep(Duration::from_millis(200)).await;

        let rows = read_run(&h.pool, "run-shared", 0, 1000).expect("read run");
        assert_eq!(
            rows.len(),
            3,
            "a second principal's events must not be appended to another's run: {:?}",
            rows.iter().map(|r| r.kind).collect::<Vec<_>>()
        );
        let owners: std::collections::BTreeSet<Option<String>> =
            rows.iter().map(|r| r.actor_user_id.clone()).collect();
        assert_eq!(
            owners,
            std::collections::BTreeSet::from([Some("user-7".to_string())]),
            "one run, one actor_user_id"
        );

        // The two models, asked the same question about the same run, agree.
        // `run_actor_user_id` reads ONE row (lowest `seq`) and speaks for all of
        // them, which is only sound because of the assertion above.
        let per_run =
            crate::events::store::run_actor_user_id(&h.pool, "run-shared").expect("run owner");
        assert_eq!(per_run, Some(Some("user-7".to_string())));
        for row in &rows {
            assert_eq!(
                per_run.clone().flatten(),
                row.actor_user_id,
                "the per-run ACL answer must hold for EVERY row of the run"
            );
        }
    }

}
