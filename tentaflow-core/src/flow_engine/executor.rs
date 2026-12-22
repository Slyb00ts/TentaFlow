// =============================================================================
// Plik: flow_engine/executor.rs
// Opis: Executor flow nowego stacku (plan v4.2). Dwa wejścia:
//       `execute_blocking` - pełny topo loop, wynikiem `FlowExecutionOutcome`;
//       `execute_streaming` - wykonuje pre-LLM nody, oddaje stream + outcome
//       receiver z aktywnym finalizerem (cancel/disconnect-resilient,
//       persist po execution_id).
// =============================================================================

use anyhow::{anyhow, Result};
use futures::stream::{BoxStream, StreamExt};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::db::models::NewFlowExecution;
use crate::db::{repository, DbPool};
use crate::flow_engine::cache::CompiledFlow;
use crate::flow_engine::envelope::{
    ChatMessage, EnvelopeDelta, FinishReason, FlowEnvelope, FlowExecutionOutcome, FlowValue,
    GenPerf, LlmStreamChunk, NodeInput, TokenUsage, TraceStatus, TraceStep,
};
use crate::flow_engine::io_mapping;
use crate::flow_engine::node_adapter::{AdapterRegistry, ExecutionContext, NodeAdapter, UsageSink};
use crate::flow_engine::types::FlowNode;

const MAX_NODES_PER_EXECUTION: usize = 256;

/// §3.11 C - engine-level progress emission. Only NodeStarted/NodeFinished are
/// emitted here; iteration/map/tool/child/router variants belong to the phases
/// (5/6) that own those blocks. Mapping `TraceStatus` → wire label keeps the
/// UI free of the full trace step.
fn emit_node_started(ctx: &ExecutionContext, node_id: &str, node_type: &str) {
    ctx.progress.emit(
        &ctx.progress_scope,
        crate::flow_engine::dispatchers::ProgressEvent::NodeStarted {
            node_id: node_id.to_string(),
            node_type: node_type.to_string(),
        },
    );
}

fn emit_node_finished(ctx: &ExecutionContext, node_id: &str, status: &TraceStatus) {
    let label = match status {
        TraceStatus::Ok => "ok",
        TraceStatus::Error { .. } => "error",
        TraceStatus::Skipped => "skipped",
    };
    ctx.progress.emit(
        &ctx.progress_scope,
        crate::flow_engine::dispatchers::ProgressEvent::NodeFinished {
            node_id: node_id.to_string(),
            status: label.to_string(),
        },
    );
}

/// Passes on why a node failed when its adapter raised a
/// [`SafeFailure`]. Any other error text stays out of the event log: it
/// may quote the content the node was handling.
fn emit_node_failure_reason(ctx: &ExecutionContext, node_id: &str, error: &anyhow::Error) {
    if let Some(failure) = error.downcast_ref::<crate::flow_engine::dispatchers::SafeFailure>() {
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::NodeFailed {
                node_id: node_id.to_string(),
                reason: failure.reason().to_string(),
            },
        );
    }
}

/// Announces the end of one top-level run on its progress scope, exactly once.
///
/// Nested runs (subflow, loop and map bodies, capability hops) share the
/// parent's scope and must not close it, so [`RunEnd::of`] hands back an inert
/// value for them. Clones share one state: the entry point that owns the run
/// and the task that settles a stream may both try to close it, and only the
/// first does. If every clone is dropped without anyone closing the run - the
/// run future was dropped by a timeout or an abort, or the task settling the
/// stream panicked - the last drop closes it as `cancelled`, so a run never
/// stays open in the log. Carries no content, only the outcome label.
///
/// `run_id` is stamped here, at publish time: a session scope carries one run
/// after another and the log may read this event after the scope moved on.
#[derive(Clone)]
struct RunEnd(Option<Arc<RunEndState>>);

struct RunEndState {
    progress: Arc<dyn crate::flow_engine::dispatchers::ProgressSink>,
    scope: String,
    run_id: String,
    cancel: CancellationToken,
    done: std::sync::atomic::AtomicBool,
}

impl RunEndState {
    fn emit_once(&self, status: &str) {
        if self.done.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        self.progress.emit(
            &self.scope,
            crate::flow_engine::dispatchers::ProgressEvent::RunFinished {
                run_id: self.run_id.clone(),
                status: status.to_string(),
            },
        );
    }
}

impl Drop for RunEndState {
    fn drop(&mut self) {
        self.emit_once("cancelled");
    }
}

impl RunEnd {
    fn of(ctx: &ExecutionContext) -> Self {
        if ctx.subflow_depth > 0 || ctx.light {
            return Self(None);
        }
        Self(Some(Arc::new(RunEndState {
            progress: ctx.progress.clone(),
            scope: ctx.progress_scope.clone(),
            run_id: ctx.request_id.clone(),
            cancel: ctx.cancel_token.clone(),
            done: std::sync::atomic::AtomicBool::new(false),
        })))
    }

    fn finish(&self, status: &str) {
        if let Some(state) = &self.0 {
            state.emit_once(status);
        }
    }

    fn finish_with(&self, outcome: &FlowExecutionOutcome) {
        self.finish(run_status(outcome.finish_reason, outcome.error.is_some()));
    }

    /// The run ended with an error before an outcome existed. A run whose
    /// cancel token fired is `cancelled`, however the cancellation surfaced.
    fn finish_err(&self) {
        if let Some(state) = &self.0 {
            let status = if state.cancel.is_cancelled() {
                "cancelled"
            } else {
                "failed"
            };
            state.emit_once(status);
        }
    }
}

/// The run-end label: cancellation first, then any failure.
fn run_status(finish_reason: FinishReason, has_error: bool) -> &'static str {
    if finish_reason == FinishReason::Cancelled {
        "cancelled"
    } else if has_error || finish_reason == FinishReason::Error {
        "failed"
    } else {
        "completed"
    }
}

/// What one envelope contributes to the step content kept by the event log:
/// its payload (binary payloads only by kind and size) and, when a retrieval put
/// them there, the passages it cites. `unchanged_from` is the envelope the step
/// was fed: passages it merely carried along are not the step's own output, and
/// repeating them under every step buries what the step actually produced.
fn envelope_snapshot(
    envelope: &FlowEnvelope,
    unchanged_from: Option<&FlowEnvelope>,
) -> serde_json::Value {
    use crate::flow_engine::envelope::FlowValue;
    let payload = match &envelope.payload {
        FlowValue::Empty => serde_json::Value::Null,
        FlowValue::Text(text) => serde_json::Value::String(text.clone()),
        FlowValue::Json(value) => value.clone(),
        FlowValue::Embedding(vector) => serde_json::json!({ "embedding_dim": vector.len() }),
        FlowValue::Audio { mime, .. }
        | FlowValue::Image { mime, .. }
        | FlowValue::Video { mime, .. }
        | FlowValue::Other { mime, .. } => serde_json::json!({ "binary": mime }),
    };
    match envelope.meta.get("rag_citations") {
        Some(citations)
            if citations.as_array().is_some_and(|c| !c.is_empty())
                && unchanged_from.is_none_or(|from| from.meta.get("rag_citations") != Some(citations)) =>
        {
            serde_json::json!({ "payload": payload, "citations": citations })
        }
        _ => payload,
    }
}

/// What an `llm` step produced, whole: the assistant turn it appended (text,
/// reasoning, tool calls) rather than the text payload alone. A step that
/// appended no assistant turn falls back to its payload.
fn llm_turn_snapshot(envelope: &FlowEnvelope) -> String {
    match appended_assistant_turn(envelope) {
        Some(turn) => serde_json::to_string_pretty(turn).unwrap_or_default(),
        None => snapshot_text(&envelope_snapshot(envelope, None)),
    }
}

/// The assistant turn a model step appended. A step whose tool call was
/// rejected (`LlmNodeAdapter::sanitize_tool_calls`) puts a user note after its
/// turn, so the turn is the last message or the one right before that note.
fn appended_assistant_turn(envelope: &FlowEnvelope) -> Option<&ChatMessage> {
    use crate::flow_engine::envelope::ChatRole;
    envelope
        .context
        .messages
        .iter()
        .rev()
        .take(2)
        .find(|message| message.role == ChatRole::Assistant)
}

fn snapshot_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

/// Reports a node's content to the progress sink, when the sink keeps it.
fn emit_node_io(
    ctx: &ExecutionContext,
    node_id: &str,
    input: Option<String>,
    output: Option<String>,
) {
    ctx.progress.emit(
        &ctx.progress_scope,
        crate::flow_engine::dispatchers::ProgressEvent::NodeIo {
            node_id: node_id.to_string(),
            input: input.map(crate::events::step_io::limit_side),
            output: output.map(crate::events::step_io::limit_side),
        },
    );
}

/// Does this chunk carry the first visible token of a streaming step?
///
/// Reasoning counts as a token. For a thinking model the stream genuinely
/// starts with reasoning, and both forwarding gates below already treat text
/// and reasoning as one class of visible narration; a text-only rule would fold
/// the entire thinking phase into TTFT and report backend latency that never
/// happened. Emptiness is tested on the reasoning STRING, not on the `Option` -
/// backends send `Some("")` alongside tool-call framing, and an empty delta is
/// not a token.
fn chunk_carries_first_token(chunk: &LlmStreamChunk) -> bool {
    !chunk.text_delta.is_empty()
        || chunk
            .reasoning_delta
            .as_ref()
            .is_some_and(|r| !r.is_empty())
}

/// The error a run ends with when `meta.deadline` passes between nodes. The
/// dispatcher reads it to answer such a run as a timeout.
pub(crate) const DEADLINE_EXCEEDED: &str = "deadline exceeded";

pub struct StreamingExecution {
    pub stream: BoxStream<'static, Result<EnvelopeDelta>>,
    pub outcome: oneshot::Receiver<FlowExecutionOutcome>,
    /// Envelope fed into the stream producer. Pre-producer nodes (stt,
    /// combine, …) finish before `execute_streaming` returns, so a handler can
    /// read their meta (e.g. `stt_transcript`) without waiting for the stream.
    pub producer_input: Arc<FlowEnvelope>,
}

/// Blocking execution. Dataflow scheduler: node startuje gdy wszystkie jego
/// poprzedniki dały output; gotowe nody lecą równolegle (`tokio::JoinSet`).
/// Fan-out z dowolnego noda wykonuje gałęzie współbieżnie, a node z N
/// wejściami (`combine`/`output`) jest naturalną barierą - scheduler odpala
/// go dopiero gdy wszystkie N gałęzi skończą. Flow liniowy degeneruje się do
/// jednego gotowego noda naraz (zachowanie jak topo loop). continue_on_error
/// z trigger.config kontroluje czy błąd przerywa flow.
pub async fn execute_blocking(
    db: DbPool,
    compiled: Arc<CompiledFlow>,
    initial: FlowEnvelope,
    ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
) -> Result<FlowExecutionOutcome> {
    let span = flow_run_span(&compiled.flow_id, &ctx);
    ctx.protect_bound_documents();
    let run_end = RunEnd::of(&ctx);
    let result = execute_blocking_inner(db, compiled, initial, ctx, adapters)
        .instrument(span)
        .await;
    match &result {
        Ok(outcome) => run_end.finish_with(outcome),
        Err(_) => run_end.finish_err(),
    }
    result
}

/// The span every flow run executes under, so a log line from any node
/// carries the run's flow, request and correlation id.
fn flow_run_span(flow_id: &str, ctx: &ExecutionContext) -> tracing::Span {
    tracing::info_span!(
        "flow_run",
        flow_id = %flow_id,
        request_id = %ctx.request_id,
        correlation_id = ctx.correlation_id.as_deref().unwrap_or(""),
    )
}

async fn execute_blocking_inner(
    db: DbPool,
    compiled: Arc<CompiledFlow>,
    initial: FlowEnvelope,
    mut ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
) -> Result<FlowExecutionOutcome> {
    let started = Instant::now();
    let initial_arc = Arc::new(initial);
    ctx.initial_envelope = initial_arc.clone();

    // SubflowRunner (§3.5) sets `parent_execution_id` so this child links back
    // to the run that spawned it; top-level runs leave it `None`. Light-mode
    // runs (loop iterations / map elements) skip the audit row entirely so a
    // 25-iteration loop never spams `flow_executions`.
    let execution_id = create_execution_record(&db, &compiled.flow_id, &ctx).await?;
    ctx.execution_id = execution_id;

    let continue_on_error = compiled.continue_on_error();
    let n = compiled.execution_order.len();
    if n > MAX_NODES_PER_EXECUTION {
        return Err(anyhow!(
            "flow exceeds {} nodes ({})",
            MAX_NODES_PER_EXECUTION,
            n
        ));
    }

    let DependencyGraph {
        mut pending_deps,
        succ_nodes,
        out_edges,
        region_internal,
    } = build_dependency_graph(&compiled, n);
    let ctx = Arc::new(ctx);
    let mut outputs: Vec<Option<Arc<FlowEnvelope>>> = vec![None; n];
    // `live_inputs[pos]` zlicza krawędzie wejściowe, które po rozwiązaniu
    // poprzednika okazały się aktywne (port producenta aktywny). Gdy wszyscy
    // poprzednicy są rozwiązani (`pending_deps==0`), node z ≥1 żywą krawędzią
    // wykonuje się normalnie, a node z zerem - jest Skipped i propaguje skip.
    let mut live_inputs: Vec<usize> = vec![0; n];
    // Aktywne porty wyjściowe per rozwiązany node (None = wszystkie aktywne,
    // Some(pusty) = node Skipped). Czytane przy propagacji skip-semantyki ORAZ
    // przez `build_inputs` - martwa krawędź nie wnosi inputu do następnika.
    let mut active_by_pos: Vec<Option<HashSet<String>>> = vec![None; n];
    let mut trace: Vec<TraceStep> = Vec::with_capacity(n);
    let mut error: Option<String> = None;
    let mut last_finish_reason: Option<FinishReason> = None;

    let mut join_set: JoinSet<NodeRun> = JoinSet::new();
    // Seed: wszystkie nody bez poprzedników (trigger) gotowe od razu.
    // Region-internal members are never seeded - the region runner drives them.
    for pos in 0..n {
        if region_internal[pos] {
            continue;
        }
        if pending_deps[pos] == 0 {
            spawn_unit(
                &mut join_set,
                &compiled,
                &adapters,
                &ctx,
                &outputs,
                &active_by_pos,
                pos,
            )?;
        }
    }

    while let Some(joined) = join_set.join_next().await {
        let run = joined.map_err(|e| anyhow!("flow node task failed to join: {e}"))?;
        // Aktywne porty wyjściowe rozwiązanego node'a (None = wszystkie aktywne).
        // Liczone po Ok/continue_on_error; przy fatalnym błędzie pętla i tak
        // abortuje resztę, więc gałęzie nie startują.
        match run.result {
            Ok(envelope) => {
                trace.push(TraceStep {
                    node_id: run.node_id.clone(),
                    node_type: run.node_type.clone(),
                    started_at_ms: run.step_started_ms,
                    duration_ms: run.duration_ms,
                    status: TraceStatus::Ok,
                    usage: None,
                });
                emit_node_finished(&ctx, &run.node_id, &TraceStatus::Ok);
                active_by_pos[run.pos] =
                    compute_active_ports(&compiled, adapters.as_ref(), run.pos, &envelope);
                outputs[run.pos] = Some(Arc::new(envelope));
            }
            Err(msg) => {
                let status = TraceStatus::Error {
                    message: msg.clone(),
                };
                emit_node_finished(&ctx, &run.node_id, &status);
                trace.push(TraceStep {
                    node_id: run.node_id.clone(),
                    node_type: run.node_type.clone(),
                    started_at_ms: run.step_started_ms,
                    duration_ms: run.duration_ms,
                    status,
                    usage: None,
                });
                if continue_on_error {
                    // Propaguj envelope sprzed błędu - następniki dostaną
                    // pierwsze dostępne wejście tego noda, fallback initial.
                    // Błędny node nie bramkuje (wszystkie porty aktywne), żeby
                    // continue_on_error zachowało dotychczasowe zachowanie.
                    let propagated = build_inputs(&compiled, run.pos, &outputs, &active_by_pos)
                        .into_iter()
                        .next()
                        .map(|i| i.envelope)
                        .unwrap_or_else(|| initial_arc.clone());
                    outputs[run.pos] = Some(propagated);
                } else {
                    error = Some(msg);
                    last_finish_reason = Some(FinishReason::Error);
                    abort_join_set(&mut join_set).await;
                    break;
                }
            }
        }

        // Cancel/deadline gate po każdym ukończonym node'ie - klient
        // disconnect / operator timeout abortuje resztę in-flight gałęzi.
        if ctx.cancel_token.is_cancelled() {
            error = Some("cancelled".into());
            last_finish_reason = Some(FinishReason::Cancelled);
            abort_join_set(&mut join_set).await;
            break;
        }
        if let Some(dl) = ctx.effective_deadline() {
            if Instant::now() >= dl {
                error = Some(DEADLINE_EXCEEDED.into());
                last_finish_reason = Some(FinishReason::Error);
                abort_join_set(&mut join_set).await;
                break;
            }
        }

        // Rozwiązanie node'a propaguje się do następników. `to_resolve` zbiera
        // pozycje, których ostatni poprzednik właśnie się rozwiązał - node ze
        // wszystkimi nieaktywnymi krawędziami wejściowymi staje się Skipped i
        // jego skip propaguje dalej (BFS po następnikach, bez rekursji).
        let mut to_resolve: Vec<usize> = vec![run.pos];
        while let Some(from_pos) = to_resolve.pop() {
            // Najpierw policz żywe krawędzie wychodzące z tego node'a. Node
            // Skipped ma w `active_by_pos` pusty zbiór - zero żywych portów.
            for (to_pos, from_port) in &out_edges[from_pos] {
                let is_live = match &active_by_pos[from_pos] {
                    // None = wszystkie porty aktywne (default adaptera).
                    None => true,
                    Some(set) => set.contains(from_port),
                };
                if is_live {
                    live_inputs[*to_pos] += 1;
                }
            }
            // Następnie zdejmij zależność per DISTINCT poprzednik (combine z
            // dwiema krawędziami od tego samego node'a liczy 1).
            for &succ in &succ_nodes[from_pos] {
                pending_deps[succ] -= 1;
                if pending_deps[succ] == 0 {
                    if live_inputs[succ] > 0 {
                        spawn_unit(
                            &mut join_set,
                            &compiled,
                            &adapters,
                            &ctx,
                            &outputs,
                            &active_by_pos,
                            succ,
                        )?;
                    } else {
                        // Wszystkie krawędzie wejściowe nieaktywne → Skipped.
                        // Brak wykonania, brak usage; skip propaguje dalej
                        // (puste porty aktywne).
                        let def_idx = compiled.execution_order[succ];
                        let node = &compiled.definition.nodes[def_idx];
                        let now_ms = ctx.clock.now_ms();
                        // §3.11 C - a skipped node still surfaces as reached:
                        // started then finished with status `skipped`.
                        emit_node_started(&ctx, &node.id, &node.node_type);
                        emit_node_finished(&ctx, &node.id, &TraceStatus::Skipped);
                        trace.push(TraceStep {
                            node_id: node.id.clone(),
                            node_type: node.node_type.clone(),
                            started_at_ms: now_ms,
                            duration_ms: 0,
                            status: TraceStatus::Skipped,
                            usage: None,
                        });
                        active_by_pos[succ] = Some(HashSet::new());
                        to_resolve.push(succ);
                    }
                }
            }
        }
    }

    // Usage attribution post-pass: per-node `usage_sink` drain raz, bucket po
    // node_id. Drain-per-node nie nadaje się przy współbieżności (drain zbiera
    // cały sink - wyścig o cudze wpisy).
    attribute_usage(&ctx, &mut trace);
    // Trace kończy się w kolejności ukończenia (out-of-order przy
    // równoległości) - sortujemy po starcie dla stabilnego widoku.
    trace.sort_by_key(|s| s.started_at_ms);

    if error.is_none() && compiled.definition.nodes.iter().any(|node|
        node.node_type == crate::flow_engine::node_adapters::activity_result::NODE_TYPE)
        && !trace.iter().any(|step|
            step.node_type == crate::flow_engine::node_adapters::activity_result::NODE_TYPE
                && matches!(step.status, TraceStatus::Ok))
    {
        error = Some("ACTIVITY_RESULT_NOT_PRODUCED: the result terminal did not complete".into());
        last_finish_reason = Some(FinishReason::Error);
    }
    let final_envelope = pick_final_envelope(&compiled, &outputs, &initial_arc);
    let aggregate_usage = aggregate_usage(&trace);
    let total_latency_ms = started.elapsed().as_millis() as i64;
    let finish_reason = last_finish_reason.unwrap_or(if error.is_some() {
        FinishReason::Error
    } else {
        FinishReason::Stop
    });
    let outcome = FlowExecutionOutcome {
        final_envelope,
        trace,
        usage: aggregate_usage,
        model: ctx.usage_sink.model(),
        perf: None,
        finish_reason,
        total_latency_ms,
        error: error.clone(),
    };

    persist_execution(&db, execution_id, &outcome, ctx.has_private_documents()).await;
    Ok(outcome)
}

/// Direct single-capability execution - no DAG, no trigger/output wrapper, no
/// pii_filter. Called by `FlowDispatcher` when there is no user-defined flow for
/// `model:service_type:modality`: the model runs straight on the executor via
/// its capability node adapter (`llm` / `vision_llm` / `tts` / `stt` /
/// `embeddings`), which is the canonical builder that turns the seed envelope
/// into a dispatcher request. Compliance AI events + token accounting still fire
/// inside the capability dispatcher (`ctx.llm` etc.), so removing the synthetic
/// flow loses no audit. Ephemeral: no `flow_executions` audit row.
pub async fn execute_direct_blocking(
    node: FlowNode,
    initial: FlowEnvelope,
    ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
) -> Result<FlowExecutionOutcome> {
    ctx.protect_bound_documents();
    let run_end = RunEnd::of(&ctx);
    let result = execute_direct_blocking_inner(node, initial, ctx, adapters).await;
    match &result {
        Ok(outcome) => run_end.finish_with(outcome),
        Err(_) => run_end.finish_err(),
    }
    result
}

async fn execute_direct_blocking_inner(
    node: FlowNode,
    initial: FlowEnvelope,
    mut ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
) -> Result<FlowExecutionOutcome> {
    let started = Instant::now();
    let initial_arc = Arc::new(initial);
    ctx.initial_envelope = initial_arc.clone();
    let ctx = Arc::new(ctx);

    let adapter = adapters.get(&node.node_type).ok_or_else(|| {
        anyhow!(
            "no adapter for direct node '{}' (type '{}')",
            node.id,
            node.node_type
        )
    })?;

    let inputs = vec![NodeInput {
        from_node_id: "direct".to_string(),
        from_port: "full".to_string(),
        envelope: initial_arc.clone(),
    }];

    let step_started = ctx.clock.now_ms();
    let attempt = Instant::now();
    emit_node_started(&ctx, &node.id, &node.node_type);
    let final_envelope = match adapter.execute(&node, &inputs, &ctx).await {
        Ok(env) => {
            emit_node_finished(&ctx, &node.id, &TraceStatus::Ok);
            env
        }
        Err(e) => {
            let msg = e.to_string();
            emit_node_failure_reason(&ctx, &node.id, &e);
            emit_node_finished(
                &ctx,
                &node.id,
                &TraceStatus::Error {
                    message: msg.clone(),
                },
            );
            // `context` (not a fresh `anyhow!`) keeps the adapter's typed error
            // downcastable for `DispatchError::from`.
            return Err(e.context(format!("direct '{}' execution failed", node.node_type)));
        }
    };

    let mut trace = vec![TraceStep {
        node_id: node.id.clone(),
        node_type: node.node_type.clone(),
        started_at_ms: step_started,
        duration_ms: attempt.elapsed().as_millis() as u64,
        status: TraceStatus::Ok,
        usage: None,
    }];
    attribute_usage(&ctx, &mut trace);
    let aggregate_usage = aggregate_usage(&trace);

    Ok(FlowExecutionOutcome {
        final_envelope,
        trace,
        usage: aggregate_usage,
        model: ctx.usage_sink.model(),
        perf: None,
        finish_reason: FinishReason::Stop,
        total_latency_ms: started.elapsed().as_millis() as i64,
        error: None,
    })
}

/// Streaming counterpart of [`execute_direct_blocking`] for a stream-producing
/// capability (the `llm` node). Builds the producer's `EnvelopeDelta` stream and
/// hands it to the shared [`finalize_streaming_flow`] task, so usage/perf/finish
/// accumulation and the usage trailer are identical to the flow path (compliance
/// token accounting downstream depends on that trailer). No DAG, no chain nodes,
/// no pii_filter; ephemeral (`execution_id = 0`, no audit row).
pub async fn execute_direct_streaming(
    db: DbPool,
    node: FlowNode,
    initial: FlowEnvelope,
    ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
) -> Result<StreamingExecution> {
    ctx.protect_bound_documents();
    let run_end = RunEnd::of(&ctx);
    let result =
        execute_direct_streaming_inner(db, node, initial, ctx, adapters, run_end.clone()).await;
    if result.is_err() {
        run_end.finish_err();
    }
    result
}

async fn execute_direct_streaming_inner(
    db: DbPool,
    node: FlowNode,
    initial: FlowEnvelope,
    mut ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
    run_end: RunEnd,
) -> Result<StreamingExecution> {
    let started = Instant::now();
    let initial_arc = Arc::new(initial);
    ctx.initial_envelope = initial_arc.clone();

    let producer = adapters.stream_producer(&node.node_type).ok_or_else(|| {
        anyhow!(
            "no StreamProducerAdapter for direct node '{}' (type '{}')",
            node.id,
            node.node_type
        )
    })?;

    let inputs = vec![NodeInput {
        from_node_id: "direct".to_string(),
        from_port: "full".to_string(),
        envelope: initial_arc.clone(),
    }];

    let producer_step_started = ctx.clock.now_ms();
    emit_node_started(&ctx, &node.id, &node.node_type);
    let envelope_stream = producer
        .produce_stream(&node, &inputs, &ctx)
        .await
        .map_err(|e| {
            emit_node_finished(
                &ctx,
                &node.id,
                &TraceStatus::Error {
                    message: e.to_string(),
                },
            );
            anyhow!("direct stream producer '{}' failed: {e}", node.id)
        })?;

    let cancel = ctx.cancel_token.clone();
    let progress = ctx.progress.clone();
    let progress_scope = ctx.progress_scope.clone();
    let (outbound_tx, outbound_rx) = mpsc::channel::<Result<EnvelopeDelta>>(64);
    let (outcome_tx, outcome_rx) = oneshot::channel::<FlowExecutionOutcome>();

    tokio::spawn(finalize_streaming_flow(
        0,
        envelope_stream,
        outbound_tx,
        outcome_tx,
        cancel,
        FinalizerInputs {
            started,
            settle: ctx.settle.clone(),
            usage_sink: ctx.usage_sink.clone(),
            producer_step_started,
            producer_node_id: node.id.clone(),
            producer_node_type: node.node_type.clone(),
            producer_input_envelope: initial_arc.clone(),
            trace: Vec::new(),
            db,
            progress,
            progress_scope,
            run_end,
            post: None,
        },
    ));

    let stream = futures::stream::unfold(outbound_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let stream: BoxStream<'static, Result<EnvelopeDelta>> = Box::pin(stream);
    Ok(StreamingExecution {
        stream,
        outcome: outcome_rx,
        producer_input: initial_arc,
    })
}

/// Wynik wykonania pojedynczego node'a w schedulerze dataflow - wraca z taska
/// `JoinSet` do pętli koordynującej.
struct NodeRun {
    pos: usize,
    node_id: String,
    node_type: String,
    step_started_ms: u64,
    duration_ms: u64,
    result: std::result::Result<FlowEnvelope, String>,
}

/// Graf zależności sterujący schedulerem dataflow + bramkowaniem gałęzi.
struct DependencyGraph {
    /// `pending_deps[pos]` = liczba odrębnych poprzedników node'a (in-degree
    /// po node'ach, nie krawędziach - combine z dwiema krawędziami od tego
    /// samego noda liczy 1). Maleje gdy poprzednik się rozwiąże (wykona lub
    /// zostanie Skipped).
    pending_deps: Vec<usize>,
    /// `succ_nodes[from]` = odrębne pozycje zależne od `from`; po jednym wpisie
    /// na poprzednika (steruje dekrementem `pending_deps`).
    succ_nodes: Vec<Vec<usize>>,
    /// `out_edges[from]` = WSZYSTKIE krawędzie wychodzące jako `(to_pos,
    /// from_port)`. Bez dedupu - liczność krawędzi (z portami) decyduje o
    /// aktywności wejść następnika (`condition` ma dwie krawędzie różnych
    /// portów do dwóch gałęzi; tylko aktywny port daje żywe wejście).
    out_edges: Vec<Vec<(usize, String)>>,
    /// `region_internal[pos]` = true for a contracted loop-region member that is
    /// NOT the entry: it is driven by the region runner, never spawned by the
    /// outer scheduler. The entry position represents the whole region.
    region_internal: Vec<bool>,
}

/// Buduje graf zależności z compiled flow. Toposort w compile gwarantuje brak
/// cykli, więc scheduler zawsze osusza JoinSet.
///
/// Inline loop regions are contracted to a single unit at their `entry_pos`:
/// every region member position is remapped to its entry, so the outer graph
/// sees the region as one node with the entry's external inputs and the exit's
/// external outputs. Internal region edges (and the `loop_back` edge) collapse
/// to self-loops and are dropped. `region_internal[pos]` marks the contracted
/// (non-entry) members so the scheduler never spawns them standalone.
fn build_dependency_graph(compiled: &CompiledFlow, n: usize) -> DependencyGraph {
    // pos → contracted owner: a region member maps to its entry_pos, every
    // other position maps to itself.
    let mut owner: Vec<usize> = (0..n).collect();
    let mut region_internal = vec![false; n];
    for region in &compiled.regions {
        for &m in &region.member_pos {
            owner[m] = region.entry_pos;
            if m != region.entry_pos {
                region_internal[m] = true;
            }
        }
    }

    // Jeden globalny HashSet par (from,pos) zamiast N HashSetów per node -
    // dedupy podwójnych krawędzi tej samej pary (rzadkie, np. dwie krawędzie do
    // jednego combine z tego samego noda) bez alokacji setu na każdy węzeł.
    let mut seen_pairs: HashSet<(usize, usize)> = HashSet::new();
    let mut pending_deps = vec![0usize; n];
    let mut succ_nodes: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut out_edges: Vec<Vec<(usize, String)>> = vec![Vec::new(); n];
    for pos in 0..n {
        // The contracted consumer: edges into a region member are dependencies
        // of the region unit (entry_pos).
        let to_pos = owner[pos];
        for &edge_idx in &compiled.incoming_edges_per_pos[pos] {
            let edge = &compiled.definition.edges[edge_idx];
            // The back edge is not a forward dependency - the region runner
            // drives the repeat, not the scheduler.
            if edge.is_loop_back() {
                continue;
            }
            if let Some(&raw_from) = compiled.run_idx_by_id.get(edge.from.as_str()) {
                // The contracted producer: the region's output is stored at its
                // entry_pos, so an external edge out of the exit is modelled as
                // coming from the entry.
                let from_pos = owner[raw_from];
                if from_pos == to_pos {
                    continue;
                }
                // Krawędź per port - sterowanie bramkowaniem.
                out_edges[from_pos].push((to_pos, edge.from_port.clone()));
                // Zależność per odrębny poprzednik - sterowanie barierą.
                if seen_pairs.insert((from_pos, to_pos)) {
                    pending_deps[to_pos] += 1;
                    succ_nodes[from_pos].push(to_pos);
                }
            }
        }
    }
    DependencyGraph {
        pending_deps,
        succ_nodes,
        out_edges,
        region_internal,
    }
}

/// Pyta adapter rozwiązanego node'a, które porty wyjściowe są aktywne dla danego
/// wyniku (§3.11 A). `None` = wszystkie aktywne (default). Lookup adaptera nie
/// może zawieść tu (spawn już go znalazł), ale defensywnie zwracamy `None`.
fn compute_active_ports(
    compiled: &CompiledFlow,
    adapters: &AdapterRegistry,
    pos: usize,
    result: &FlowEnvelope,
) -> Option<HashSet<String>> {
    let def_idx = compiled.execution_order[pos];
    let node = &compiled.definition.nodes[def_idx];
    adapters
        .get(&node.node_type)
        .and_then(|a| a.active_output_ports(node, result))
}

/// Buduje inputs z ukończonych poprzedników i spawnuje adapter node'a jako task.
/// Wołane tylko gdy `pending_deps[pos]==0`, więc wszystkie poprzedniki mają już
/// `Some(output)`.
fn spawn_node(
    join_set: &mut JoinSet<NodeRun>,
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &Arc<ExecutionContext>,
    outputs: &[Option<Arc<FlowEnvelope>>],
    active_ports: &[Option<HashSet<String>>],
    pos: usize,
) -> Result<()> {
    let def_idx = compiled.execution_order[pos];
    // Borrow node tylko do lookupu adaptera - NIE klonujemy FlowNode (config to
    // potencjalnie duży serde_json::Value). Task dostaje `Arc<CompiledFlow>`
    // (refcount bump) i czyta node przez indeks.
    let node = &compiled.definition.nodes[def_idx];
    let adapter = adapters.get(&node.node_type).ok_or_else(|| {
        anyhow!(
            "no adapter for node '{}' (type '{}')",
            node.id,
            node.node_type
        )
    })?;
    let inputs = build_inputs(compiled, pos, outputs, active_ports);
    // §3.11 C - NodeStarted emitted on the coordinator thread before the task
    // spawns, so events keep the scheduler's resolution order (NodeFinished is
    // emitted back in the join loop).
    emit_node_started(ctx, &node.id, &node.node_type);
    let compiled = compiled.clone();
    let ctx = ctx.clone();
    let initial = ctx.initial_envelope.clone();
    let step_started_ms = ctx.clock.now_ms();
    join_set.spawn(async move {
        let node = &compiled.definition.nodes[def_idx];
        let attempt = Instant::now();
        // io-mapping seam (§3.12): the inbound scope is the deterministically
        // chosen first input (single-input is the common shape; for fan-in
        // nodes like combine/output we pick the branch with the lowest
        // `from_node_id`, matching combine's own merge ordering so the same
        // flow reads the same branch across runs), falling back to the flow's
        // initial envelope for the trigger. The adapter sees a config with
        // input_mapping results overlaid and output_mapping writes its results
        // into the result's variables.
        let inbound: &FlowEnvelope =
            io_mapping_inbound(&inputs).unwrap_or_else(|| initial.as_ref());
        let result = run_node_with_io_mapping(adapter.as_ref(), node, inbound, &inputs, &ctx).await;
        let duration_ms = attempt.elapsed().as_millis() as u64;
        if let Err(e) = &result {
            emit_node_failure_reason(&ctx, &node.id, e);
        }
        NodeRun {
            pos,
            node_id: node.id.clone(),
            node_type: node.node_type.clone(),
            step_started_ms,
            duration_ms,
            result: result.map_err(|e| e.to_string()),
        }
    });
    Ok(())
}

/// Spawns a scheduler unit at `pos`: an inline loop region (when `pos` is a
/// region entry) runs its sub-DAG repeatedly inline; any other position runs as
/// a single node. The region's result envelope is stored at `entry_pos`, so the
/// contracted dependency graph (which maps the region's exit-outgoing edges to
/// the entry) propagates it to the region's successors.
fn spawn_unit(
    join_set: &mut JoinSet<NodeRun>,
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &Arc<ExecutionContext>,
    outputs: &[Option<Arc<FlowEnvelope>>],
    active_ports: &[Option<HashSet<String>>],
    pos: usize,
) -> Result<()> {
    let Some(region) = compiled.region_at_entry(pos) else {
        return spawn_node(
            join_set,
            compiled,
            adapters,
            ctx,
            outputs,
            active_ports,
            pos,
        );
    };
    let region = region.clone();
    let def_idx = compiled.execution_order[region.entry_pos];
    let entry_node = &compiled.definition.nodes[def_idx];
    let entry_node_id = entry_node.id.clone();
    let entry_node_type = entry_node.node_type.clone();
    // Seed envelope = the region's single external input (falls back to the
    // flow's initial envelope for a triggerless harness).
    let inputs = build_inputs(compiled, region.entry_pos, outputs, active_ports);
    let seed: FlowEnvelope = inputs
        .first()
        .map(|i| (*i.envelope).clone())
        .unwrap_or_else(|| (*ctx.initial_envelope).clone());

    emit_node_started(ctx, &entry_node_id, &entry_node_type);
    let compiled = compiled.clone();
    let adapters = adapters.clone();
    let ctx = ctx.clone();
    let step_started_ms = ctx.clock.now_ms();
    join_set.spawn(async move {
        let attempt = Instant::now();
        let result = run_loop_region(&compiled, &adapters, &ctx, &region, seed).await;
        let duration_ms = attempt.elapsed().as_millis() as u64;
        NodeRun {
            pos: region.entry_pos,
            node_id: entry_node_id,
            node_type: entry_node_type,
            step_started_ms,
            duration_ms,
            result: result.map_err(|e| e.to_string()),
        }
    });
    Ok(())
}

/// What a region that ran ahead of the stream producer hands back to the
/// streaming pass: its final envelope and the one trace step that stands for
/// the whole region, as on the blocking path.
struct RegionStep {
    envelope: FlowEnvelope,
    trace: TraceStep,
}

/// Runs a loop region that sits BEFORE the flow's stream producer (a search
/// loop feeding the block that streams the answer). The streaming pass walks
/// positions one by one, and a region member's output is read from the region's
/// entry slot, so running the members as plain nodes would hand each of them
/// the entry's output instead of its predecessor's.
async fn run_region_before_producer(
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &ExecutionContext,
    region: &crate::flow_engine::cache::LoopRegion,
    outputs: &[Option<Arc<FlowEnvelope>>],
    active_ports: &[Option<HashSet<String>>],
) -> Result<RegionStep> {
    let entry_node = &compiled.definition.nodes[compiled.execution_order[region.entry_pos]];
    let inputs = build_inputs(compiled, region.entry_pos, outputs, active_ports);
    let seed: FlowEnvelope = inputs
        .first()
        .map(|i| (*i.envelope).clone())
        .unwrap_or_else(|| (*ctx.initial_envelope).clone());
    let started_at_ms = ctx.clock.now_ms();
    let attempt = Instant::now();
    emit_node_started(ctx, &entry_node.id, &entry_node.node_type);
    let region_ctx = Arc::new(ctx.clone());
    let envelope = run_loop_region(compiled, adapters, &region_ctx, region, seed)
        .await
        .map_err(|e| {
            emit_node_failure_reason(ctx, &entry_node.id, &e);
            emit_node_finished(
                ctx,
                &entry_node.id,
                &TraceStatus::Error {
                    message: e.to_string(),
                },
            );
            e.context(format!("loop region '{}' failed", region.id))
        })?;
    emit_node_finished(ctx, &entry_node.id, &TraceStatus::Ok);
    Ok(RegionStep {
        envelope,
        trace: TraceStep {
            node_id: entry_node.id.clone(),
            node_type: entry_node.node_type.clone(),
            started_at_ms,
            duration_ms: attempt.elapsed().as_millis() as u64,
            status: TraceStatus::Ok,
            usage: take_node_usage(ctx, &entry_node.id),
        },
    })
}

/// Runs an inline loop region: the region's internal sub-DAG executes
/// repeatedly over ONE evolving envelope (conversation history accumulates in
/// `context.messages` across iterations - this is the whole point) until a
/// structural stop condition, the iteration budget, or cancel/deadline. The
/// loop stops when the last assistant message carries no tool calls (the agent
/// produced a final answer). With `final_pass`, one extra grace iteration runs
/// after budget exhaustion with `meta.loop_final_pass=true` so the body's llm
/// block drops tools. Cancel/deadline surface as a node error so the executor
/// aborts the flow, mirroring `loop_block.rs`.
async fn run_loop_region(
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &Arc<ExecutionContext>,
    region: &crate::flow_engine::cache::LoopRegion,
    seed: FlowEnvelope,
) -> Result<FlowEnvelope> {
    let mut current = seed;
    let mut iterations: u32 = 0;
    let mut truncated = false;
    // Runtime budget override: agent_context stamps `meta.loop_max_iterations`
    // from the agent's per-definition `max_iterations`, so a single seeded
    // region serves agents with different budgets. It overrides the compile-time
    // region budget but is still clamped to the same hard cap (parity with the
    // legacy loop block's resolution). A gated region is not the agent's tool
    // loop: its rounds are a review budget set on the block itself, and the
    // orchestrator's tool budget riding in meta would let a critic that never
    // approves keep the planner going for dozens of rounds.
    let max_iterations = if region.gated {
        region.max_iterations
    } else {
        current
            .meta
            .get("loop_max_iterations")
            .and_then(|v| v.as_i64())
            .filter(|n| *n > 0)
            .map(|n| (n as u32).min(crate::flow_engine::cache::LOOP_REGION_MAX_ITERATIONS_CAP))
            .unwrap_or(region.max_iterations)
    };
    let exit_reason: &str = loop {
        // Cancel / deadline are checked before each iteration so a long agent
        // loop honours a client disconnect or the flow deadline without waiting
        // for the iteration body to finish (parity with loop_block.rs).
        if ctx.cancel_token.is_cancelled() {
            break "cancelled";
        }
        if ctx
            .effective_deadline()
            .is_some_and(|d| Instant::now() >= d)
        {
            break "cancelled";
        }
        if iterations >= max_iterations {
            break "max_iterations";
        }

        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationStarted {
                node_id: region.id.clone(),
                n: iterations + 1,
                max: max_iterations,
            },
        );
        current = execute_subdag(compiled, adapters, ctx, region, current).await?;
        iterations += 1;
        // Lepkosc uciecia: znacznik jedzie w envelope, wiec przezywa kolejne
        // iteracje sam z siebie - ale trzymamy go OBOK, zeby zadna zmiana w ciele
        // petli nie mogla go po cichu zgubic. Wynik tury nie moze twierdzic, ze
        // wszystko sie udalo, jesli ktorykolwiek krok zostal uciety w polowie.
        truncated |= current
            .meta
            .get(crate::flow_engine::cache::LLM_TRUNCATED_META)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationFinished {
                node_id: region.id.clone(),
                n: iterations,
            },
        );

        if region.gated {
            // A gated region spins over deterministic work (delegate → wait →
            // judge), where no assistant turn carries tool calls, so the tool
            // -loop stop would end it after one pass. The `critic_gate` block
            // inside decides instead, and it is visible and deletable in the
            // Flow Builder: delete it and the region falls back to the rule
            // below.
            let satisfied = current
                .meta
                .get(crate::flow_engine::cache::LOOP_SHOULD_EXIT_META)
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if satisfied {
                break "gate_satisfied";
            }
        } else if !last_assistant_has_tool_calls(&current) {
            // Structural stop: a final assistant turn WITHOUT tool calls means
            // the agent answered and the loop is done. This replaces
            // meta.harness_done.
            break "no_tool_calls";
        }
    };

    // Grace summary: one extra iteration with loop_final_pass=true after the
    // budget is exhausted, so the body's llm block drops tools and produces a
    // final answer instead of another tool call. Only on max_iterations, and
    // only when cancel/deadline have not already fired.
    if region.final_pass
        && exit_reason == "max_iterations"
        && !ctx.cancel_token.is_cancelled()
        && ctx.effective_deadline().is_none_or(|d| Instant::now() < d)
    {
        current
            .meta
            .insert("loop_final_pass".into(), serde_json::Value::Bool(true));
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationStarted {
                node_id: region.id.clone(),
                n: iterations + 1,
                max: max_iterations,
            },
        );
        current = execute_subdag(compiled, adapters, ctx, region, current).await?;
        iterations += 1;
        current.meta.remove("loop_final_pass");
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationFinished {
                node_id: region.id.clone(),
                n: iterations,
            },
        );
        if ctx.cancel_token.is_cancelled()
            || ctx
                .effective_deadline()
                .is_some_and(|d| Instant::now() >= d)
        {
            return Err(anyhow!(
                "loop region '{}': cancelled during final pass after {iterations} iteration(s)",
                region.id
            ));
        }
        ensure_final_pass_answered(&current, &region.id, iterations)?;
    }

    current.meta.insert(
        "loop_iterations".into(),
        serde_json::Value::from(iterations),
    );
    current.meta.insert(
        "loop_exit_reason".into(),
        serde_json::Value::String(exit_reason.to_string()),
    );
    // Przepisujemy znacznik z NASZEJ lepkiej flagi, a nie zostawiamy go temu, co
    // przyniosla ostatnia iteracja: grace-pass `final_pass` wola model jeszcze raz
    // i jego envelope moze juz nie niesc uciecia z iteracji wczesniejszej.
    if truncated {
        current.meta.insert(
            crate::flow_engine::cache::LLM_TRUNCATED_META.to_string(),
            serde_json::Value::Bool(true),
        );
    }
    if exit_reason == "cancelled" {
        if matches!(current.payload, FlowValue::Empty) {
            current.payload = FlowValue::Text(String::new());
        }
        return Err(anyhow!(
            "loop region '{}': cancelled after {iterations} iteration(s)",
            region.id
        ));
    }
    Ok(current)
}

/// Runs the region's internal sub-DAG once over `seed`, returning the evolved
/// envelope. Members whose internal predecessors have all produced run
/// together, so two branches leaving one member (a vector search beside a
/// graph search) do not wait for each other; a chain degenerates to one
/// member at a time. The exit member's output is the iteration result.
async fn execute_subdag(
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &Arc<ExecutionContext>,
    region: &crate::flow_engine::cache::LoopRegion,
    seed: FlowEnvelope,
) -> Result<FlowEnvelope> {
    let member_set: HashSet<usize> = region.member_pos.iter().copied().collect();
    // Internal inputs of a member: edges from other members, loop_back excluded.
    let internal_edges = |pos: usize| {
        compiled.incoming_edges_per_pos[pos]
            .iter()
            .map(|&edge_idx| &compiled.definition.edges[edge_idx])
            .filter(|edge| !edge.is_loop_back())
            .filter_map(|edge| {
                let from_pos = *compiled.run_idx_by_id.get(edge.from.as_str())?;
                member_set.contains(&from_pos).then_some((edge, from_pos))
            })
            .collect::<Vec<_>>()
    };
    let mut member_out: HashMap<usize, Arc<FlowEnvelope>> = HashMap::new();
    let seed_arc = Arc::new(seed);

    let mut waiting: Vec<usize> = region.member_pos.clone();
    while !waiting.is_empty() {
        let (ready, rest): (Vec<usize>, Vec<usize>) = waiting.into_iter().partition(|&pos| {
            internal_edges(pos)
                .iter()
                .all(|(_, from_pos)| member_out.contains_key(from_pos))
        });
        if ready.is_empty() {
            return Err(anyhow!(
                "loop region '{}': members wait on each other",
                region.id
            ));
        }
        let runs = ready.iter().map(|&pos| {
            let node = &compiled.definition.nodes[compiled.execution_order[pos]];
            // The entry additionally takes the seed, which carries the
            // accumulated state from the previous iteration.
            let mut inputs: Vec<NodeInput> = internal_edges(pos)
                .into_iter()
                .filter_map(|(edge, from_pos)| {
                    Some(NodeInput {
                        from_node_id: edge.from.clone(),
                        from_port: edge.from_port.clone(),
                        envelope: member_out.get(&from_pos)?.clone(),
                    })
                })
                .collect();
            if pos == region.entry_pos {
                inputs.push(NodeInput {
                    from_node_id: "__loop_region_seed__".to_string(),
                    from_port: "full".to_string(),
                    envelope: seed_arc.clone(),
                });
            }
            let seed_arc = &seed_arc;
            async move {
                let adapter = adapters.get(&node.node_type).ok_or_else(|| {
                    anyhow!(
                        "no adapter for node '{}' (type '{}')",
                        node.id,
                        node.node_type
                    )
                })?;
                let inbound: &FlowEnvelope =
                    io_mapping_inbound(&inputs).unwrap_or_else(|| seed_arc.as_ref());
                // Every member reports its own start and end in every round,
                // so the event log times each block and keeps what it was
                // given and returned per round. The entry is the exception:
                // its node id already names the step that spans the region.
                let reported = pos != region.entry_pos;
                if reported {
                    emit_node_started(ctx, &node.id, &node.node_type);
                }
                let result =
                    run_node_with_io_mapping(adapter.as_ref(), node, inbound, &inputs, ctx).await;
                if reported {
                    match &result {
                        Ok(_) => emit_node_finished(ctx, &node.id, &TraceStatus::Ok),
                        Err(e) => {
                            emit_node_failure_reason(ctx, &node.id, e);
                            emit_node_finished(
                                ctx,
                                &node.id,
                                &TraceStatus::Error {
                                    message: e.to_string(),
                                },
                            );
                        }
                    }
                }
                Ok::<_, anyhow::Error>((pos, result?))
            }
        });
        for (pos, result) in futures::future::try_join_all(runs).await? {
            member_out.insert(pos, Arc::new(result));
        }
        waiting = rest;
    }

    let exit_out = member_out
        .remove(&region.exit_pos)
        .ok_or_else(|| anyhow!("loop region '{}': exit node produced no output", region.id))?;
    Ok(Arc::try_unwrap(exit_out).unwrap_or_else(|arc| (*arc).clone()))
}

/// Streams an inline loop region (codex-style live token streaming). Behaves
/// exactly like `run_loop_region` for control flow (structural stop, iteration
/// budget, grace final pass, cancel/deadline) but, on each iteration, runs the
/// region's `llm` member through `produce_stream` and forwards its text /
/// reasoning deltas to `outbound` AS THEY ARRIVE - so the client sees every
/// turn's narration and the final answer token-by-token. The non-llm members
/// (`compact_context`, `tool_exec`) run blocking around the streamed llm step.
///
/// Returns the fully accumulated final envelope (one envelope threaded through
/// every iteration, conversation history grown in place) so the post-producer
/// finalizer can run `persist_turn` / `output` over the complete turn.
///
/// `outbound` carries only forward-progress deltas (text/reasoning + a final
/// finish marker). Tool-call deltas are reassembled internally into the
/// accumulated assistant message; they never go to the client as visible text.
#[allow(clippy::too_many_arguments)]
async fn run_loop_region_streaming(
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &Arc<ExecutionContext>,
    region: &crate::flow_engine::cache::LoopRegion,
    seed: FlowEnvelope,
    outbound: &mpsc::Sender<Result<EnvelopeDelta>>,
    last_usage: &mut Option<TokenUsage>,
    last_perf: &mut Option<GenPerf>,
    last_finish: &mut Option<FinishReason>,
) -> Result<FlowEnvelope> {
    let mut current = seed;
    let mut iterations: u32 = 0;
    let max_iterations = current
        .meta
        .get("loop_max_iterations")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0)
        .map(|n| (n as u32).min(crate::flow_engine::cache::LOOP_REGION_MAX_ITERATIONS_CAP))
        .unwrap_or(region.max_iterations);

    let exit_reason: &str = loop {
        if ctx.cancel_token.is_cancelled() {
            break "cancelled";
        }
        if ctx
            .effective_deadline()
            .is_some_and(|d| Instant::now() >= d)
        {
            break "cancelled";
        }
        if iterations >= max_iterations {
            break "max_iterations";
        }

        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationStarted {
                node_id: region.id.clone(),
                n: iterations + 1,
                max: max_iterations,
            },
        );
        current = execute_subdag_streaming(
            compiled, adapters, ctx, region, current, outbound, last_usage, last_perf,
        )
        .await?;
        iterations += 1;
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationFinished {
                node_id: region.id.clone(),
                n: iterations,
            },
        );

        if !last_assistant_has_tool_calls(&current) {
            break "no_tool_calls";
        }
    };

    if region.final_pass
        && exit_reason == "max_iterations"
        && !ctx.cancel_token.is_cancelled()
        && ctx.effective_deadline().is_none_or(|d| Instant::now() < d)
    {
        current
            .meta
            .insert("loop_final_pass".into(), serde_json::Value::Bool(true));
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationStarted {
                node_id: region.id.clone(),
                n: iterations + 1,
                max: max_iterations,
            },
        );
        current = execute_subdag_streaming(
            compiled, adapters, ctx, region, current, outbound, last_usage, last_perf,
        )
        .await?;
        iterations += 1;
        current.meta.remove("loop_final_pass");
        ctx.progress.emit(
            &ctx.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::IterationFinished {
                node_id: region.id.clone(),
                n: iterations,
            },
        );
        if ctx.cancel_token.is_cancelled()
            || ctx
                .effective_deadline()
                .is_some_and(|d| Instant::now() >= d)
        {
            return Err(anyhow!(
                "loop region '{}': cancelled during final pass after {iterations} iteration(s)",
                region.id
            ));
        }
        ensure_final_pass_answered(&current, &region.id, iterations)?;
    }

    current.meta.insert(
        "loop_iterations".into(),
        serde_json::Value::from(iterations),
    );
    current.meta.insert(
        "loop_exit_reason".into(),
        serde_json::Value::String(exit_reason.to_string()),
    );
    if exit_reason == "cancelled" {
        return Err(anyhow!(
            "loop region '{}': cancelled after {iterations} iteration(s)",
            region.id
        ));
    }
    // The final iteration ended without tool calls (structural stop) or the
    // budget summary closed it; the agent's final answer is in place. Surface a
    // Stop finish for the client trailer.
    *last_finish = Some(FinishReason::Stop);
    Ok(current)
}

/// One streaming pass over the region's internal sub-DAG. Mirrors
/// `execute_subdag` (sequential topo pass, ≤1 internal input per non-output
/// member, R4) but the single `llm` member runs through `produce_stream`: its
/// text / reasoning deltas are forwarded to `outbound` live and the full
/// assistant message (content + reassembled tool calls) is appended to the
/// threaded envelope - exactly what the blocking llm adapter's `execute` does,
/// so a tool_exec member downstream sees the same `tool_calls` it would in the
/// blocking region. Non-llm members run blocking.
async fn execute_subdag_streaming(
    compiled: &Arc<CompiledFlow>,
    adapters: &Arc<AdapterRegistry>,
    ctx: &Arc<ExecutionContext>,
    region: &crate::flow_engine::cache::LoopRegion,
    seed: FlowEnvelope,
    outbound: &mpsc::Sender<Result<EnvelopeDelta>>,
    last_usage: &mut Option<TokenUsage>,
    last_perf: &mut Option<GenPerf>,
) -> Result<FlowEnvelope> {
    let member_set: HashSet<usize> = region.member_pos.iter().copied().collect();
    let mut member_out: HashMap<usize, Arc<FlowEnvelope>> = HashMap::new();
    let seed_arc = Arc::new(seed);

    for &pos in &region.member_pos {
        let def_idx = compiled.execution_order[pos];
        let node = &compiled.definition.nodes[def_idx];

        let mut inputs: Vec<NodeInput> = Vec::new();
        for &edge_idx in &compiled.incoming_edges_per_pos[pos] {
            let edge = &compiled.definition.edges[edge_idx];
            if edge.is_loop_back() {
                continue;
            }
            let Some(&from_pos) = compiled.run_idx_by_id.get(edge.from.as_str()) else {
                continue;
            };
            if !member_set.contains(&from_pos) {
                continue;
            }
            if let Some(env) = member_out.get(&from_pos) {
                inputs.push(NodeInput {
                    from_node_id: edge.from.clone(),
                    from_port: edge.from_port.clone(),
                    envelope: env.clone(),
                });
            }
        }
        if pos == region.entry_pos {
            inputs.push(NodeInput {
                from_node_id: "__loop_region_seed__".to_string(),
                from_port: "full".to_string(),
                envelope: seed_arc.clone(),
            });
        }

        // The `llm` member streams; every other member runs blocking. io-mapping
        // never overlays a stream producer (R7), so the streamed member takes the
        // raw-config produce_stream path while the rest keep the io-mapping seam.
        let result = if adapters.is_stream_producer(&node.node_type) {
            stream_llm_member(
                adapters, node, &inputs, ctx, outbound, last_usage, last_perf,
            )
            .await?
        } else {
            let inbound: &FlowEnvelope =
                io_mapping_inbound(&inputs).unwrap_or_else(|| seed_arc.as_ref());
            let adapter = adapters.get(&node.node_type).ok_or_else(|| {
                anyhow!(
                    "no adapter for node '{}' (type '{}')",
                    node.id,
                    node.node_type
                )
            })?;
            run_node_with_io_mapping(adapter.as_ref(), node, inbound, &inputs, ctx).await?
        };
        member_out.insert(pos, Arc::new(result));
    }

    let exit_out = member_out
        .remove(&region.exit_pos)
        .ok_or_else(|| anyhow!("loop region '{}': exit node produced no output", region.id))?;
    Ok(Arc::try_unwrap(exit_out).unwrap_or_else(|arc| (*arc).clone()))
}

/// Runs the region's `llm` member as a live stream: drives `produce_stream`,
/// forwards text / reasoning deltas to the client, and reassembles the full
/// assistant turn (content + tool calls) into the output envelope - the same
/// shape `LlmNodeAdapter::execute` would append, so downstream `tool_exec` and
/// the structural stop see identical `context.messages`. A backend error in the
/// stream is forwarded to the client and surfaced as a node error so the region
/// (and the flow) abort, matching the blocking path's error propagation.
async fn stream_llm_member(
    adapters: &Arc<AdapterRegistry>,
    node: &FlowNode,
    inputs: &[NodeInput],
    ctx: &Arc<ExecutionContext>,
    outbound: &mpsc::Sender<Result<EnvelopeDelta>>,
    last_usage: &mut Option<TokenUsage>,
    last_perf: &mut Option<GenPerf>,
) -> Result<FlowEnvelope> {
    // Each model call of the loop is a step of its own: the request the model was
    // given (reported by the adapter as it builds it) and the turn it produced.
    emit_node_started(ctx, &node.id, &node.node_type);
    let result =
        stream_llm_member_turn(adapters, node, inputs, ctx, outbound, last_usage, last_perf).await;
    match &result {
        Ok(envelope) => {
            if ctx.progress.wants_io() {
                emit_node_io(ctx, &node.id, None, Some(llm_turn_snapshot(envelope)));
            }
            emit_node_finished(ctx, &node.id, &TraceStatus::Ok);
        }
        Err(error) => emit_node_finished(
            ctx,
            &node.id,
            &TraceStatus::Error {
                message: error.to_string(),
            },
        ),
    }
    result
}

async fn stream_llm_member_turn(
    adapters: &Arc<AdapterRegistry>,
    node: &FlowNode,
    inputs: &[NodeInput],
    ctx: &Arc<ExecutionContext>,
    outbound: &mpsc::Sender<Result<EnvelopeDelta>>,
    last_usage: &mut Option<TokenUsage>,
    last_perf: &mut Option<GenPerf>,
) -> Result<FlowEnvelope> {
    let producer = adapters.stream_producer(&node.node_type).ok_or_else(|| {
        anyhow!(
            "no StreamProducerAdapter for region member '{}' (type '{}')",
            node.id,
            node.node_type
        )
    })?;
    let mut stream = producer.produce_stream(node, inputs, ctx).await?;

    let mut content = String::new();
    let mut reasoning_content = String::new();
    let mut tool_calls = ToolCallAccumulator::new();
    let mut finish_reason: Option<FinishReason> = None;
    // Per-CALL flag, so the harness gets per-STEP semantics: this function runs
    // once per loop-region iteration, and TTFT is measured against the
    // request that started THAT step, not against the whole run.
    let mut first_token_emitted = false;

    while let Some(item) = stream.next().await {
        let chunk = match item {
            Ok(EnvelopeDelta::Llm(c)) => c,
            Ok(EnvelopeDelta::Audio(_)) => {
                // The region's llm member produces text deltas; an audio delta
                // here would be a bug in the producer, not a recoverable case.
                return Err(anyhow!(
                    "region llm member '{}' produced an audio delta",
                    node.id
                ));
            }
            Err(e) => {
                let msg = format!("{e}");
                let _ = outbound.send(Err(anyhow!("{msg}"))).await;
                return Err(anyhow!(
                    "region llm member '{}' stream error: {msg}",
                    node.id
                ));
            }
        };

        if !first_token_emitted && chunk_carries_first_token(&chunk) {
            first_token_emitted = true;
            ctx.progress.emit(
                &ctx.progress_scope,
                crate::flow_engine::dispatchers::ProgressEvent::FirstToken {
                    node_id: node.id.clone(),
                },
            );
        }

        if !content.is_empty() || !chunk.text_delta.is_empty() {
            content.push_str(&chunk.text_delta);
        }
        if let Some(reasoning) = &chunk.reasoning_delta {
            reasoning_content.push_str(reasoning);
        }
        tool_calls.absorb(&chunk.tool_calls);
        if let Some(u) = chunk.usage.as_ref() {
            *last_usage = Some(*u);
            ctx.usage_sink.record(&node.id, *u);
            if ctx.progress.wants_io() {
                ctx.progress.emit(
                    &ctx.progress_scope,
                    crate::flow_engine::dispatchers::ProgressEvent::NodeModel {
                        node_id: node.id.clone(),
                        requested: None,
                        served: chunk.model.clone(),
                        prompt_tokens: Some(u.prompt_tokens),
                        completion_tokens: Some(u.completion_tokens),
                    },
                );
            }
        }
        if let Some(p) = chunk.perf {
            *last_perf = Some(p);
        }
        if let Some(fr) = chunk.finish_reason {
            finish_reason = Some(fr);
        }

        // Forward only visible narration (text/reasoning); tool-call deltas stay
        // internal. The finish marker is emitted once, by the finalizer's own
        // trailer, so intermediate iteration finishes are suppressed here.
        if !chunk.text_delta.is_empty() || chunk.reasoning_delta.is_some() {
            let forwarded = EnvelopeDelta::Llm(crate::flow_engine::envelope::LlmStreamChunk {
                flush_speech: chunk.flush_speech,
                choice_index: chunk.choice_index,
                text_delta: chunk.text_delta,
                reasoning_delta: chunk.reasoning_delta,
                tool_calls: Vec::new(),
                usage: None,
                perf: None,
                finish_reason: None,
                model: None,
                error: None,
                tools_unavailable: chunk.tools_unavailable,
            });
            if outbound.send(Ok(forwarded)).await.is_err() {
                // Client disconnected; stop forwarding but let the iteration body
                // finish so the region's accumulation stays consistent. The next
                // cancel/deadline check in the loop ends the run.
                break;
            }
        }
    }
    let _ = finish_reason;

    // Build the assistant turn identical to the blocking llm adapter: clone the
    // input envelope, set the text payload, append the assistant message with
    // any reassembled tool calls.
    let mut out: FlowEnvelope = inputs
        .first()
        .map(|i| (*i.envelope).clone())
        .unwrap_or_else(|| (*ctx.initial_envelope).clone());
    // Same contract as the blocking adapter: the prompt lives only in the
    // payload, which the next line overwrites with the answer. Without
    // persisting it the harness loop loses the user's request after the first
    // iteration (`LlmNodeAdapter::payload_user_message`).
    if let Some(user) = crate::flow_engine::node_adapters::llm::LlmNodeAdapter::payload_user_message(
        &out,
        &out.context.messages,
    ) {
        out.context.messages.push(user);
    }
    out.payload = FlowValue::Text(content.clone());
    let mut assistant = ChatMessage::assistant(content);
    assistant.reasoning_content = (!reasoning_content.is_empty()).then_some(reasoning_content);
    // Streaming reassembles arguments from deltas, so a stream cut by the token
    // budget ends mid-string exactly like the blocking path - and poisons the
    // history the same way (`LlmNodeAdapter::sanitize_tool_calls`).
    let (calls, note) = crate::flow_engine::node_adapters::llm::LlmNodeAdapter::sanitize_tool_calls(
        tool_calls.finish(),
        // A stream that ended without saying why is treated as complete; only
        // an explicit `length` marks the cut that truncates arguments.
        finish_reason.unwrap_or(FinishReason::Stop),
    );
    if !calls.is_empty() {
        assistant.tool_calls = Some(calls);
    }
    out.context.messages.push(assistant);
    if let Some(note) = note {
        tracing::warn!("{note}");
        out.context.messages.push(ChatMessage::user(note));
    }
    Ok(out)
}

/// Reassembles streamed `ToolCallDelta` fragments into complete `LlmToolCall`s.
/// id/name open a slot; argument text accumulates per `index` (OpenAI tool-call
/// streaming shape). Bounded so a forged index cannot allocate unboundedly.
struct ToolCallAccumulator {
    slots: Vec<(String, String, String)>,
}

impl ToolCallAccumulator {
    const MAX_SLOTS: usize = 256;

    fn new() -> Self {
        Self { slots: Vec::new() }
    }

    fn absorb(&mut self, deltas: &[crate::flow_engine::envelope::ToolCallDelta]) {
        for delta in deltas {
            let idx = delta.index as usize;
            if idx >= Self::MAX_SLOTS {
                continue;
            }
            while self.slots.len() <= idx {
                self.slots
                    .push((String::new(), String::new(), String::new()));
            }
            let slot = &mut self.slots[idx];
            if let Some(id) = &delta.id {
                slot.0 = id.clone();
            }
            if let Some(name) = &delta.function_name {
                slot.1.push_str(name);
            }
            if let Some(args) = &delta.arguments_delta {
                slot.2.push_str(args);
            }
        }
    }

    fn finish(self) -> Vec<crate::flow_engine::envelope::LlmToolCall> {
        self.slots
            .into_iter()
            .filter(|(id, name, _)| !id.is_empty() || !name.is_empty())
            .map(
                |(id, name, arguments)| crate::flow_engine::envelope::LlmToolCall {
                    id,
                    name,
                    arguments,
                },
            )
            .collect()
    }
}

/// Refuses a grace iteration that came back without an answer.
///
/// The grace pass is the agent's LAST call: nothing runs after it, so an empty
/// assistant turn there would end the run as completed with nothing said - the
/// caller (an `agent` block, the chat) would take the empty text as the answer.
/// The model has already been told that the tools are gone
/// (`llm::FINAL_PASS_NOTE`), so a second identical call is not worth its cost;
/// the run fails and says why.
fn ensure_final_pass_answered(
    envelope: &FlowEnvelope,
    owner_id: &str,
    iterations: u32,
) -> Result<()> {
    let answered = envelope
        .context
        .messages
        .iter()
        .rev()
        .find(|m| m.role == crate::flow_engine::envelope::ChatRole::Assistant)
        .is_some_and(|m| !m.text_or_default().trim().is_empty());
    if answered {
        return Ok(());
    }
    Err(anyhow!(
        "loop '{owner_id}': the agent used up its tool rounds and its final answer after \
         {iterations} iteration(s) was empty; the model most likely tried another tool call \
         after the tools were withdrawn - raise the agent's iteration budget or use a model \
         that follows the final-answer instruction"
    ))
}

/// True when the conversation's last assistant message requested tool calls.
/// The inline loop continues while the agent is still calling tools and stops
/// when it returns a final answer (assistant turn with no tool calls).
fn last_assistant_has_tool_calls(envelope: &FlowEnvelope) -> bool {
    envelope
        .context
        .messages
        .iter()
        .rev()
        .find(|m| m.role == crate::flow_engine::envelope::ChatRole::Assistant)
        .and_then(|m| m.tool_calls.as_ref())
        .is_some_and(|calls| !calls.is_empty())
}

/// Timeout pojedynczego node'a-liścia (np. jeden call LLM / extraction / embeddings).
/// Budżet jest PER-CALL, nie globalny dla całego flow: jeden chat/extraction może
/// trwać do 600 s. W pętli każda iteracja to świeży node LLM, więc każda dostaje
/// własne 600 s - nie ma globalnej ściany czasu, w którą musi zmieścić się suma
/// wszystkich wywołań.
pub(crate) const NODE_TIMEOUT_SECS: u64 = 600;

/// Hard ceiling on a budget a block declares for itself. `timeout_secs` is
/// operator input, and without an upper bound a typo parks an executor slot
/// for years instead of failing.
const MAX_NODE_TIMEOUT_SECS: u64 = 86_400;

/// Wall-clock budget of one leaf node.
///
/// `NODE_TIMEOUT_SECS` is a FLOOR, not a ceiling. Blocks that own a long,
/// bounded wait declare it in their own config - `delegate_cli` drives a whole
/// vendor turn, `ask_user` and `patch_review` wait for a person, `exec_command`
/// runs a build - and a node killed at 600 s while its own limit said 900
/// reports a timeout that was never the configured one. The floor stays because
/// it is what protects every node that declares nothing.
///
/// It is `max`, not "the declared value when present", because for some blocks
/// `timeout_secs` bounds an INNER operation (the command, the question) and the
/// block still has to settle its run, reap a child and write its rows
/// afterwards. Taking the inner budget as the outer wall would abort exactly
/// during that cleanup; a floor can only ever lengthen the wall.
pub(crate) fn node_timeout(node: &FlowNode) -> std::time::Duration {
    if bounds_its_own_work(node.node_type.as_str()) {
        return std::time::Duration::from_secs(MAX_NODE_TIMEOUT_SECS);
    }
    let declared = node
        .config
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(MAX_NODE_TIMEOUT_SECS);
    std::time::Duration::from_secs(declared.max(NODE_TIMEOUT_SECS))
}

/// Blocks that put a deadline on every piece of their work themselves, so
/// their wall clock is only the hard ceiling. A total budget failed work that
/// was still moving.
///
/// - `tentagraf_openie` / `tentagraf_build` call a model once per fragment of
///   a document; how long they run follows the document's size and the model's
///   speed, and a long document against a remote model hit the total budget.
/// - `tool_exec` bounds each tool call (`tool_timeout_secs`), except a flow
///   tool, whose own blocks are bounded one by one, and the tools that wait
///   with a limit of their own. A search flow under a busy model outran 600 s
///   for the whole node and the agent lost an answer that was on its way.
fn bounds_its_own_work(node_type: &str) -> bool {
    matches!(
        node_type,
        "tentagraf_openie" | "tentagraf_build" | "tool_exec"
    )
}

/// Node'y-kontenery, które ORKIESTRUJĄ wiele iteracji/podflow. Ich wewnętrzne
/// nody-liście są już indywidualnie limitowane przez `NODE_TIMEOUT_SECS`, więc
/// nałożenie 600 s na sam kontener błędnie ograniczyłoby CAŁĄ pętlę do 600 s
/// łącznie. Te typy są zwolnione z per-node timeoutu (ich czas trwania jest
/// ograniczony przez `max_iterations` + per-node budżet ich wewnętrznych nodów).
fn is_container_node_type(node_type: &str) -> bool {
    matches!(node_type, "loop" | "subflow" | "map" | "spawn")
}

/// Generic io-mapping seam (§3.12) shared by the blocking and streaming paths.
/// Evaluates `input_mapping` against `inbound`, runs the adapter on a config
/// with the results overlaid, then evaluates `output_mapping` against the
/// result and writes the variables. Nodes without either mapping key take the
/// zero-cost fast path (no scope built, no node clone). io-mapping expression
/// failures become node errors (with node name + expression + cause).
async fn run_node_with_io_mapping(
    adapter: &dyn NodeAdapter,
    node: &FlowNode,
    inbound: &FlowEnvelope,
    inputs: &[NodeInput],
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope> {
    // Containers (loop/subflow/map/spawn) drive many inner nodes, each with its
    // own budget - bounding the container here would kill the whole loop at one
    // node's budget instead of at `max_iterations`.
    if is_container_node_type(node.node_type.as_str()) {
        return run_node_io_inner(adapter, node, inbound, inputs, ctx).await;
    }

    let node_id = node.id.clone();
    let budget = node_timeout(node);
    let result = match tokio::time::timeout(
        budget,
        run_node_io_inner(adapter, node, inbound, inputs, ctx),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => Err(anyhow!(
            "node '{node_id}' timeout after {}s",
            budget.as_secs()
        )),
    };
    if ctx.progress.wants_io() {
        // The llm adapter reports the exact prompt it sent; the envelope it was
        // built from would replace it as the step's recorded input.
        let input = match inputs {
            _ if node.node_type == "llm" => None,
            [] => None,
            [only] => Some(snapshot_text(&envelope_snapshot(&only.envelope, None))),
            several => Some(snapshot_text(&serde_json::Value::Array(
                several
                    .iter()
                    .map(|i| envelope_snapshot(&i.envelope, None))
                    .collect(),
            ))),
        };
        let output = match &result {
            Ok(envelope) if node.node_type == "llm" => llm_turn_snapshot(envelope),
            Ok(envelope) => snapshot_text(&envelope_snapshot(
                envelope,
                inputs.first().map(|i| i.envelope.as_ref()),
            )),
            Err(error) => format!("error: {error:#}"),
        };
        emit_node_io(ctx, &node_id, input, Some(output));
    }
    result
}

/// Wewnętrzna ścieżka io-mapping bez wrapu timeoutu (timeout nakłada wołający).
async fn run_node_io_inner(
    adapter: &dyn NodeAdapter,
    node: &FlowNode,
    inbound: &FlowEnvelope,
    inputs: &[NodeInput],
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope> {
    if !io_mapping::has_io_mapping(node) {
        return adapter.execute(node, inputs, ctx).await;
    }

    let overlaid_config = io_mapping::apply_input_mapping(node, inbound).map_err(|e| anyhow!(e))?;
    // Clone the node only when a mapping is present; swap in the overlaid config
    // so the adapter (incl. addon.*) reads computed settings transparently.
    let mut mapped_node = node.clone();
    mapped_node.config = overlaid_config;

    let mut result = adapter.execute(&mapped_node, inputs, ctx).await?;
    io_mapping::apply_output_mapping(node, &mut result).map_err(|e| anyhow!(e))?;
    Ok(result)
}

/// Abortuje i osusza pozostałe taski po fatalnym błędzie/cancel/deadline, żeby
/// żaden in-flight adapter nie pisał do `usage_sink` po `attribute_usage`.
async fn abort_join_set(join_set: &mut JoinSet<NodeRun>) {
    join_set.abort_all();
    while join_set.join_next().await.is_some() {}
}

/// Rozdziela usage z `usage_sink` na TraceStep wg node_id. Drain raz na koniec
/// (po osuszeniu JoinSet) - bezpieczne przy współbieżności, w przeciwieństwie do
/// drain-per-node w trakcie.
fn attribute_usage(ctx: &ExecutionContext, trace: &mut [TraceStep]) {
    let drained = ctx.usage_sink.drain();
    if drained.is_empty() {
        return;
    }
    let mut by_node: HashMap<String, TokenUsage> = HashMap::new();
    for (id, u) in drained {
        by_node.entry(id).or_default().add(&u);
    }
    for step in trace.iter_mut() {
        if let Some(u) = by_node.get(&step.node_id) {
            if *u != TokenUsage::default() {
                step.usage = Some(u.clone());
            }
        }
    }
}

/// Streaming execution. Wykonuje pre-producer nody w toposorcie, napędza
/// producenta strumienia (LLM, harness loop/subflow, addon stream block lub
/// inline loop region - codex-style live token streaming), spawnuje finalizer i
/// zwraca StreamingExecution natychmiast.
///
/// The `flow_run` span covers the setup up to the returned handle; the
/// spawned stream finalizer runs outside it.
pub async fn execute_streaming(
    db: DbPool,
    compiled: Arc<CompiledFlow>,
    initial: FlowEnvelope,
    ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
) -> Result<StreamingExecution> {
    let span = flow_run_span(&compiled.flow_id, &ctx);
    ctx.protect_bound_documents();
    let run_end = RunEnd::of(&ctx);
    let result = execute_streaming_inner(db, compiled, initial, ctx, adapters, run_end.clone())
        .instrument(span)
        .await;
    if result.is_err() {
        run_end.finish_err();
    }
    result
}

async fn execute_streaming_inner(
    db: DbPool,
    compiled: Arc<CompiledFlow>,
    initial: FlowEnvelope,
    mut ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
    run_end: RunEnd,
) -> Result<StreamingExecution> {
    let started = Instant::now();
    let initial_arc = Arc::new(initial);
    ctx.initial_envelope = initial_arc.clone();

    // An inline loop region wired as the stream producer (its exit emits a
    // `from_port="stream"` edge) streams every iteration's narration and the
    // final answer token-by-token. The region runner drives the iterations
    // inline and the post-producer blocking nodes (`persist_turn`, `output`) run
    // over the fully accumulated turn once the stream settles.
    if compiled.stream_producer_region(adapters.as_ref()).is_some() {
        return execute_streaming_region(
            db,
            compiled,
            initial_arc,
            ctx,
            adapters,
            started,
            run_end,
        )
        .await;
    }

    let execution_id = create_execution_record(&db, &compiled.flow_id, &ctx).await?;
    ctx.execution_id = execution_id;

    let producer_run_idx = compiled
        .stream_producer_run_idx(adapters.as_ref())
        .ok_or_else(|| anyhow!("execute_streaming called on non-streaming flow"))?;
    let producer_def_idx = compiled.execution_order[producer_run_idx];
    let producer_node = &compiled.definition.nodes[producer_def_idx];

    let n = compiled.execution_order.len();
    let mut outputs: Vec<Option<Arc<FlowEnvelope>>> = vec![None; n];
    // Bramkowanie gałęzi (§3.11 A) jak w `execute_blocking`: aktywne porty per
    // rozwiązany node (None = wszystkie, Some(pusty) = Skipped). Topo loop
    // gwarantuje, że poprzednicy są rozwiązani przed następnikiem.
    let mut active_by_pos: Vec<Option<HashSet<String>>> = vec![None; n];
    let mut trace: Vec<TraceStep> = Vec::with_capacity(n);

    // Pre-producer topo loop. Cancel/deadline checked between nodes - same
    // contract as `execute_blocking`. The producer's streaming dispatch has
    // its own finalizer honouring these flags during the stream.
    for run_idx in 0..producer_run_idx {
        if ctx.cancel_token.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        if let Some(dl) = ctx.effective_deadline() {
            if Instant::now() >= dl {
                return Err(anyhow!(DEADLINE_EXCEEDED));
            }
        }
        let def_idx = compiled.execution_order[run_idx];
        let node = &compiled.definition.nodes[def_idx];
        if compiled.position_is_region_internal(run_idx) {
            continue;
        }
        // Node ze wszystkimi krawędziami wejściowymi nieaktywnymi (np. gałąź
        // STT przy payloadzie Text) jest Skipped - nie wykonuje się, a jego
        // pusty zbiór aktywnych portów propaguje skip na następniki.
        if !node_has_live_input(&compiled, run_idx, &outputs, &active_by_pos) {
            emit_node_started(&ctx, &node.id, &node.node_type);
            emit_node_finished(&ctx, &node.id, &TraceStatus::Skipped);
            trace.push(TraceStep {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
                started_at_ms: ctx.clock.now_ms(),
                duration_ms: 0,
                status: TraceStatus::Skipped,
                usage: None,
            });
            active_by_pos[run_idx] = Some(HashSet::new());
            continue;
        }
        // A region is skipped like any node when its input branch is: the
        // entry's only live edges come from outside the region.
        if let Some(region) = compiled.region_at_entry(run_idx) {
            let step = run_region_before_producer(
                &compiled,
                &adapters,
                &ctx,
                region,
                &outputs,
                &active_by_pos,
            )
            .await?;
            trace.push(step.trace);
            outputs[run_idx] = Some(Arc::new(step.envelope));
            continue;
        }
        let inputs = build_inputs(&compiled, run_idx, &outputs, &active_by_pos);
        let adapter = adapters.get(&node.node_type).ok_or_else(|| {
            anyhow!(
                "no adapter for node '{}' (type '{}')",
                node.id,
                node.node_type
            )
        })?;
        let step_started = ctx.clock.now_ms();
        let attempt_started = Instant::now();
        emit_node_started(&ctx, &node.id, &node.node_type);
        // Same io-mapping seam as the blocking path: input_mapping overlay
        // before execute, output_mapping write after. Variables computed by a
        // pre-producer node are visible to the streaming producer downstream.
        // Inbound scope chosen deterministically (see `io_mapping_inbound`).
        let inbound: &FlowEnvelope =
            io_mapping_inbound(&inputs).unwrap_or_else(|| ctx.initial_envelope.as_ref());
        let envelope = run_node_with_io_mapping(adapter.as_ref(), node, inbound, &inputs, &ctx)
            .await
            .map_err(|e| {
                emit_node_failure_reason(&ctx, &node.id, &e);
                emit_node_finished(
                    &ctx,
                    &node.id,
                    &TraceStatus::Error {
                        message: e.to_string(),
                    },
                );
                // `context` keeps the adapter's typed error (e.g. "no STT
                // service") downcastable for `DispatchError::from`.
                e.context(format!("pre-producer node '{}' failed", node.id))
            })?;
        emit_node_finished(&ctx, &node.id, &TraceStatus::Ok);
        let duration_ms = attempt_started.elapsed().as_millis() as u64;
        let usage = take_node_usage(&ctx, &node.id);
        trace.push(TraceStep {
            node_id: node.id.clone(),
            node_type: node.node_type.clone(),
            started_at_ms: step_started,
            duration_ms,
            status: TraceStatus::Ok,
            usage,
        });
        active_by_pos[run_idx] =
            compute_active_ports(&compiled, adapters.as_ref(), run_idx, &envelope);
        outputs[run_idx] = Some(Arc::new(envelope));
    }

    // §3.11 B - streaming dispatch via the generalized stream producer slot
    // (LLM is one such producer). The producer builds the EnvelopeDelta stream;
    // the executor no longer assumes the LLM-only path. The producer config is
    // passed raw (no io-mapping overlay): R7 rejects io-mapping on a stream
    // producer at validation precisely because this path cannot apply it, so
    // blocking and streaming dispatch never diverge on the same saved flow.
    if !node_has_live_input(&compiled, producer_run_idx, &outputs, &active_by_pos) {
        return Err(anyhow!(
            "stream producer '{}' has no live inputs (all upstream branches skipped)",
            producer_node.id
        ));
    }
    let producer_inputs = build_inputs(&compiled, producer_run_idx, &outputs, &active_by_pos);
    let producer = adapters
        .stream_producer(&producer_node.node_type)
        .ok_or_else(|| {
            anyhow!(
                "no StreamProducerAdapter for node '{}' (type '{}')",
                producer_node.id,
                producer_node.node_type
            )
        })?;
    let producer_step_started = ctx.clock.now_ms();
    emit_node_started(&ctx, &producer_node.id, &producer_node.node_type);
    let mut envelope_stream: BoxStream<'static, Result<EnvelopeDelta>> = producer
        .produce_stream(producer_node, &producer_inputs, &ctx)
        .await
        .map_err(|e| {
            emit_node_finished(
                &ctx,
                &producer_node.id,
                &TraceStatus::Error {
                    message: e.to_string(),
                },
            );
            anyhow!("stream producer '{}' failed: {e}", producer_node.id)
        })?;

    // Stage 3d Krok 2c-2: fold streaming chain (intermediate streaming-aware
    // nodes po producencie, np. pii_filter / tts_stream_bridge). Każdy node
    // konsumuje upstream EnvelopeDelta i produkuje downstream - mogą zmienić
    // kind (LLM → Audio przez tts_stream_bridge).
    let producer_input_envelope = producer_inputs
        .first()
        .map(|i| i.envelope.clone())
        .unwrap_or_else(|| initial_arc.clone());
    let chain_run_idxs = compiled.streaming_chain_run_idxs(adapters.as_ref());
    for &chain_run_idx in &chain_run_idxs {
        let chain_def_idx = compiled.execution_order[chain_run_idx];
        let chain_node = &compiled.definition.nodes[chain_def_idx];
        let streaming = adapters
            .streaming_adapter(&chain_node.node_type)
            .ok_or_else(|| {
                anyhow!(
                    "streaming chain node '{}' (type '{}') missing StreamingNodeAdapter - \
                     compile-time R7 should have rejected this",
                    chain_node.id,
                    chain_node.node_type
                )
            })?;
        envelope_stream = streaming
            .process_stream(
                chain_node,
                envelope_stream,
                producer_input_envelope.clone(),
                &ctx,
            )
            .await
            .map_err(|e| anyhow!("chain node '{}' process_stream failed: {e}", chain_node.id))?;
    }

    let cancel = ctx.cancel_token.clone();
    let (outbound_tx, outbound_rx) = mpsc::channel::<Result<EnvelopeDelta>>(64);
    let (outcome_tx, outcome_rx) = oneshot::channel::<FlowExecutionOutcome>();

    let producer_node_id = producer_node.id.clone();
    let producer_node_type = producer_node.node_type.clone();
    let db_for_task = db.clone();
    // §3.11 C - the streaming producer's NodeFinished is emitted by the
    // finalizer once the stream settles (ok/cancel/error), carrying the
    // producer identity captured here so the spawned task stays self-contained.
    let progress = ctx.progress.clone();
    let progress_scope = ctx.progress_scope.clone();

    tokio::spawn(finalize_streaming_flow(
        execution_id,
        envelope_stream,
        outbound_tx,
        outcome_tx,
        cancel,
        FinalizerInputs {
            started,
            settle: ctx.settle.clone(),
            usage_sink: ctx.usage_sink.clone(),
            producer_step_started,
            producer_node_id,
            producer_node_type,
            producer_input_envelope: producer_input_envelope.clone(),
            trace,
            db: db_for_task,
            progress,
            progress_scope,
            run_end,
            post: Some(PostProducer {
                compiled: compiled.clone(),
                adapters: adapters.clone(),
                ctx,
                producer_run_idx,
                chain: chain_run_idxs,
                outputs,
                active_by_pos,
            }),
        },
    ));

    let stream = futures::stream::unfold(outbound_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let stream: BoxStream<'static, Result<EnvelopeDelta>> = Box::pin(stream);
    Ok(StreamingExecution {
        stream,
        outcome: outcome_rx,
        producer_input: producer_input_envelope,
    })
}

/// Streaming dispatch for a flow whose stream producer is an inline loop region.
/// Pre-producer nodes (positions before the region entry) run blocking in topo
/// order; the region then streams every iteration's narration + final answer to
/// the client live; once the stream settles, the post-producer blocking nodes
/// (`persist_turn`, `output`) run over the fully accumulated turn so the durable
/// history and outcome reflect the complete conversation. The whole tail runs in
/// a spawned task so `StreamingExecution` returns immediately.
async fn execute_streaming_region(
    db: DbPool,
    compiled: Arc<CompiledFlow>,
    initial_arc: Arc<FlowEnvelope>,
    mut ctx: ExecutionContext,
    adapters: Arc<AdapterRegistry>,
    started: Instant,
    run_end: RunEnd,
) -> Result<StreamingExecution> {
    let execution_id = create_execution_record(&db, &compiled.flow_id, &ctx).await?;
    ctx.execution_id = execution_id;

    let region = compiled
        .stream_producer_region(adapters.as_ref())
        .ok_or_else(|| anyhow!("execute_streaming_region called on a non-region flow"))?
        .clone();
    let producer_run_idx = region.entry_pos;

    let n = compiled.execution_order.len();
    let mut outputs: Vec<Option<Arc<FlowEnvelope>>> = vec![None; n];
    let mut active_by_pos: Vec<Option<HashSet<String>>> = vec![None; n];
    let mut trace: Vec<TraceStep> = Vec::with_capacity(n);

    // Pre-producer topo pass (conversation_history, agent_context, …). Mirrors
    // the generic streaming path: skip-gating, io-mapping seam, cancel/deadline.
    for run_idx in 0..producer_run_idx {
        if ctx.cancel_token.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        if let Some(dl) = ctx.effective_deadline() {
            if Instant::now() >= dl {
                return Err(anyhow!(DEADLINE_EXCEEDED));
            }
        }
        let def_idx = compiled.execution_order[run_idx];
        let node = &compiled.definition.nodes[def_idx];
        if compiled.position_is_region_internal(run_idx) {
            continue;
        }
        if !node_has_live_input(&compiled, run_idx, &outputs, &active_by_pos) {
            emit_node_started(&ctx, &node.id, &node.node_type);
            emit_node_finished(&ctx, &node.id, &TraceStatus::Skipped);
            trace.push(TraceStep {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
                started_at_ms: ctx.clock.now_ms(),
                duration_ms: 0,
                status: TraceStatus::Skipped,
                usage: None,
            });
            active_by_pos[run_idx] = Some(HashSet::new());
            continue;
        }
        // A region is skipped like any node when its input branch is: the
        // entry's only live edges come from outside the region.
        if let Some(region) = compiled.region_at_entry(run_idx) {
            let step = run_region_before_producer(
                &compiled,
                &adapters,
                &ctx,
                region,
                &outputs,
                &active_by_pos,
            )
            .await?;
            trace.push(step.trace);
            outputs[run_idx] = Some(Arc::new(step.envelope));
            continue;
        }
        let inputs = build_inputs(&compiled, run_idx, &outputs, &active_by_pos);
        let adapter = adapters.get(&node.node_type).ok_or_else(|| {
            anyhow!(
                "no adapter for node '{}' (type '{}')",
                node.id,
                node.node_type
            )
        })?;
        let step_started = ctx.clock.now_ms();
        let attempt_started = Instant::now();
        emit_node_started(&ctx, &node.id, &node.node_type);
        let inbound: &FlowEnvelope =
            io_mapping_inbound(&inputs).unwrap_or_else(|| ctx.initial_envelope.as_ref());
        let envelope = run_node_with_io_mapping(adapter.as_ref(), node, inbound, &inputs, &ctx)
            .await
            .map_err(|e| {
                emit_node_failure_reason(&ctx, &node.id, &e);
                emit_node_finished(
                    &ctx,
                    &node.id,
                    &TraceStatus::Error {
                        message: e.to_string(),
                    },
                );
                anyhow!("pre-producer node '{}' failed: {e:#}", node.id)
            })?;
        emit_node_finished(&ctx, &node.id, &TraceStatus::Ok);
        let duration_ms = attempt_started.elapsed().as_millis() as u64;
        let usage = take_node_usage(&ctx, &node.id);
        trace.push(TraceStep {
            node_id: node.id.clone(),
            node_type: node.node_type.clone(),
            started_at_ms: step_started,
            duration_ms,
            status: TraceStatus::Ok,
            usage,
        });
        active_by_pos[run_idx] =
            compute_active_ports(&compiled, adapters.as_ref(), run_idx, &envelope);
        outputs[run_idx] = Some(Arc::new(envelope));
    }

    // Region seed = the region's single external input (entry inputs), falling
    // back to the flow's initial envelope.
    let seed_inputs = build_inputs(&compiled, producer_run_idx, &outputs, &active_by_pos);
    let seed: FlowEnvelope = seed_inputs
        .first()
        .map(|i| (*i.envelope).clone())
        .unwrap_or_else(|| (*initial_arc).clone());
    let producer_input = Arc::new(seed.clone());

    let entry_def_idx = compiled.execution_order[region.entry_pos];
    let producer_node_id = compiled.definition.nodes[entry_def_idx].id.clone();
    let producer_node_type = compiled.definition.nodes[entry_def_idx].node_type.clone();
    let producer_step_started = ctx.clock.now_ms();
    emit_node_started(&ctx, &producer_node_id, &producer_node_type);

    let ctx = Arc::new(ctx);
    let (outbound_tx, outbound_rx) = mpsc::channel::<Result<EnvelopeDelta>>(64);
    let (outcome_tx, outcome_rx) = oneshot::channel::<FlowExecutionOutcome>();

    tokio::spawn(run_region_stream_finalizer(RegionFinalizerInputs {
        execution_id,
        compiled,
        adapters,
        ctx,
        region,
        seed,
        outputs,
        active_by_pos,
        trace,
        outbound_tx,
        outcome_tx,
        db,
        started,
        producer_run_idx,
        producer_node_id,
        producer_node_type,
        producer_step_started,
        run_end,
    }));

    let stream = futures::stream::unfold(outbound_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let stream: BoxStream<'static, Result<EnvelopeDelta>> = Box::pin(stream);
    Ok(StreamingExecution {
        stream,
        outcome: outcome_rx,
        producer_input,
    })
}

struct RegionFinalizerInputs {
    execution_id: i64,
    compiled: Arc<CompiledFlow>,
    adapters: Arc<AdapterRegistry>,
    ctx: Arc<ExecutionContext>,
    region: crate::flow_engine::cache::LoopRegion,
    seed: FlowEnvelope,
    outputs: Vec<Option<Arc<FlowEnvelope>>>,
    active_by_pos: Vec<Option<HashSet<String>>>,
    trace: Vec<TraceStep>,
    outbound_tx: mpsc::Sender<Result<EnvelopeDelta>>,
    outcome_tx: oneshot::Sender<FlowExecutionOutcome>,
    db: DbPool,
    started: Instant,
    producer_run_idx: usize,
    producer_node_id: String,
    producer_node_type: String,
    producer_step_started: u64,
    run_end: RunEnd,
}

/// Drives the region stream, runs post-producer blocking nodes over the
/// accumulated turn, then builds + persists the outcome. Region iterations
/// stream their narration live (forwarded through `outbound_tx`); the loop's
/// final accumulated envelope (full `context.messages`) feeds `persist_turn` and
/// `output` so the durable history and the outcome reflect the complete turn.
async fn run_region_stream_finalizer(inputs: RegionFinalizerInputs) {
    let RegionFinalizerInputs {
        execution_id,
        compiled,
        adapters,
        ctx,
        region,
        seed,
        mut outputs,
        mut active_by_pos,
        mut trace,
        outbound_tx,
        outcome_tx,
        db,
        started,
        producer_run_idx,
        producer_node_id,
        producer_node_type,
        producer_step_started,
        run_end,
    } = inputs;

    let producer_attempt = Instant::now();
    let mut last_usage: Option<TokenUsage> = None;
    let mut last_perf: Option<GenPerf> = None;
    let mut last_finish: Option<FinishReason> = None;

    let region_result = run_loop_region_streaming(
        &compiled,
        &adapters,
        &ctx,
        &region,
        seed,
        &outbound_tx,
        &mut last_usage,
        &mut last_perf,
        &mut last_finish,
    )
    .await;

    let producer_duration_ms = producer_attempt.elapsed().as_millis() as u64;

    let final_envelope = match region_result {
        Ok(env) => {
            if ctx.progress.wants_io() {
                emit_node_io(
                    &ctx,
                    &producer_node_id,
                    None,
                    Some(snapshot_text(&envelope_snapshot(&env, None))),
                );
            }
            emit_node_finished(&ctx, &producer_node_id, &TraceStatus::Ok);
            trace.push(TraceStep {
                node_id: producer_node_id.clone(),
                node_type: producer_node_type.clone(),
                started_at_ms: producer_step_started,
                duration_ms: producer_duration_ms,
                status: TraceStatus::Ok,
                usage: last_usage.filter(|u| *u != TokenUsage::default()),
            });
            env
        }
        Err(e) => {
            let msg = e.to_string();
            emit_node_finished(
                &ctx,
                &producer_node_id,
                &TraceStatus::Error {
                    message: msg.clone(),
                },
            );
            trace.push(TraceStep {
                node_id: producer_node_id.clone(),
                node_type: producer_node_type.clone(),
                started_at_ms: producer_step_started,
                duration_ms: producer_duration_ms,
                status: TraceStatus::Error {
                    message: msg.clone(),
                },
                usage: last_usage.filter(|u| *u != TokenUsage::default()),
            });
            // A backend error was already forwarded by the member that met it, but
            // a failure before any stream existed (no model, a step ahead of the
            // model refusing) was not: without this the consumer reads a clean end
            // of stream, which is an empty answer reported as a success. A nested
            // run's outcome is dropped by whoever forwards its stream, so the
            // stream is the only place its parent can learn the run failed.
            let cancelled = ctx.cancel_token.is_cancelled();
            if !cancelled {
                let _ = outbound_tx.send(Err(anyhow!("{msg}"))).await;
            }
            let finish = if cancelled {
                FinishReason::Cancelled
            } else {
                FinishReason::Error
            };
            let outcome = FlowExecutionOutcome {
                final_envelope: (*ctx.initial_envelope).clone(),
                trace,
                usage: TokenUsage::default(),
                model: ctx.usage_sink.model(),
                perf: last_perf,
                finish_reason: finish,
                total_latency_ms: started.elapsed().as_millis() as i64,
                error: Some(msg),
            };
            run_end.finish_with(&outcome);
            persist_execution(&db, execution_id, &outcome, ctx.has_private_documents()).await;
            let _ = outcome_tx.send(outcome);
            return;
        }
    };

    // The region's output is stored at its entry slot (the contracted producer
    // position), so post-producer nodes resolve their inputs through it exactly
    // as the blocking scheduler's contraction does.
    let final_arc = Arc::new(final_envelope);
    outputs[producer_run_idx] = Some(final_arc.clone());
    active_by_pos[producer_run_idx] =
        compute_active_ports(&compiled, adapters.as_ref(), producer_run_idx, &final_arc);

    let post_error = run_post_producer_nodes(
        &compiled,
        adapters.as_ref(),
        &ctx,
        producer_run_idx,
        &[],
        &mut outputs,
        &mut active_by_pos,
        &mut trace,
    )
    .await;

    // Trailer: one terminal finish marker so the client's stream settles with a
    // finish_reason (intermediate iteration finishes were suppressed).
    let finish_reason = if post_error.is_some() {
        FinishReason::Error
    } else {
        last_finish.unwrap_or(FinishReason::Stop)
    };
    // Announced before the trailer reaches the client and before the outcome
    // is persisted, so the client's next request on this scope cannot overtake
    // the end of this run.
    run_end.finish(run_status(finish_reason, post_error.is_some()));
    let usage = last_usage.unwrap_or_default();
    let trailer = EnvelopeDelta::Llm(crate::flow_engine::envelope::LlmStreamChunk {
        flush_speech: false,
        choice_index: 0,
        text_delta: String::new(),
        reasoning_delta: None,
        tool_calls: Vec::new(),
        usage: Some(usage),
        perf: last_perf,
        finish_reason: Some(finish_reason),
        model: None,
        error: post_error.clone(),
        tools_unavailable: false,
    });
    let _ = outbound_tx.send(Ok(trailer)).await;
    drop(outbound_tx);

    trace.sort_by_key(|s| s.started_at_ms);
    // The blocking path drains the sink onto its trace steps before summing;
    // the streaming finalizer summed a trace nobody had attributed, so every
    // streaming flow reported zero tokens however much it spent. The agent
    // harness streams, so an agent run settled at 0 no matter what it did.
    attribute_usage(&ctx, &mut trace);
    let aggregate_usage = aggregate_usage(&trace);
    let outcome = FlowExecutionOutcome {
        final_envelope: (*final_arc).clone(),
        trace,
        usage: aggregate_usage,
        model: ctx.usage_sink.model(),
        perf: last_perf,
        finish_reason,
        total_latency_ms: started.elapsed().as_millis() as i64,
        error: post_error,
    };
    persist_execution(&db, execution_id, &outcome, ctx.has_private_documents()).await;
    let _ = outcome_tx.send(outcome);
}

/// Runs the blocking nodes that stand after the stream producer, over the
/// producer's settled output stored at `outputs[producer_run_idx]`: the node
/// that writes the turn, the node that checks the answer. The `output` sink
/// never runs as a node on the streaming path - the stream IS the output - and
/// `skip` names the stream chain, which already ran as part of the stream.
/// Returns the failure that stopped the tail, if any.
#[allow(clippy::too_many_arguments)]
async fn run_post_producer_nodes(
    compiled: &CompiledFlow,
    adapters: &AdapterRegistry,
    ctx: &ExecutionContext,
    producer_run_idx: usize,
    skip: &[usize],
    outputs: &mut [Option<Arc<FlowEnvelope>>],
    active_by_pos: &mut [Option<HashSet<String>>],
    trace: &mut Vec<TraceStep>,
) -> Option<String> {
    let n = compiled.execution_order.len();
    let mut post_error: Option<String> = None;
    for run_idx in (producer_run_idx + 1)..n {
        let def_idx = compiled.execution_order[run_idx];
        let node = &compiled.definition.nodes[def_idx];
        if node.node_type == "output" {
            continue;
        }
        if compiled.position_is_region_internal(run_idx) || skip.contains(&run_idx) {
            continue;
        }
        if !node_has_live_input(compiled, run_idx, outputs, active_by_pos) {
            active_by_pos[run_idx] = Some(HashSet::new());
            continue;
        }
        let inputs = build_inputs(compiled, run_idx, outputs, active_by_pos);
        let adapter = match adapters.get(&node.node_type) {
            Some(a) => a,
            None => {
                post_error = Some(format!(
                    "no adapter for post-producer node '{}' (type '{}')",
                    node.id, node.node_type
                ));
                break;
            }
        };
        let step_started = ctx.clock.now_ms();
        let attempt = Instant::now();
        emit_node_started(ctx, &node.id, &node.node_type);
        let inbound: &FlowEnvelope =
            io_mapping_inbound(&inputs).unwrap_or_else(|| ctx.initial_envelope.as_ref());
        match run_node_with_io_mapping(adapter.as_ref(), node, inbound, &inputs, ctx).await {
            Ok(env) => {
                emit_node_finished(ctx, &node.id, &TraceStatus::Ok);
                trace.push(TraceStep {
                    node_id: node.id.clone(),
                    node_type: node.node_type.clone(),
                    started_at_ms: step_started,
                    duration_ms: attempt.elapsed().as_millis() as u64,
                    status: TraceStatus::Ok,
                    usage: take_node_usage(ctx, &node.id),
                });
                active_by_pos[run_idx] =
                    compute_active_ports(compiled, adapters, run_idx, &env);
                outputs[run_idx] = Some(Arc::new(env));
            }
            Err(e) => {
                let msg = e.to_string();
                emit_node_failure_reason(ctx, &node.id, &e);
                emit_node_finished(
                    ctx,
                    &node.id,
                    &TraceStatus::Error {
                        message: msg.clone(),
                    },
                );
                trace.push(TraceStep {
                    node_id: node.id.clone(),
                    node_type: node.node_type.clone(),
                    started_at_ms: step_started,
                    duration_ms: attempt.elapsed().as_millis() as u64,
                    status: TraceStatus::Error {
                        message: msg.clone(),
                    },
                    usage: None,
                });
                post_error = Some(format!("post-producer node '{}' failed: {msg}", node.id));
                break;
            }
        }
    }
    post_error
}

struct FinalizerInputs {
    started: Instant,
    settle: Arc<crate::flow_engine::node_adapter::RunSettle>,
    /// Shared with the executing flow: the finalizer settles the outcome, so it
    /// is the place that has to name the model the tokens were spent on.
    usage_sink: Arc<UsageSink>,
    producer_step_started: u64,
    producer_node_id: String,
    producer_node_type: String,
    producer_input_envelope: Arc<FlowEnvelope>,
    trace: Vec<TraceStep>,
    db: DbPool,
    /// §3.11 C - NodeFinished for the streaming producer is emitted here once
    /// the stream settles (the producer's start was emitted by the executor).
    progress: Arc<dyn crate::flow_engine::dispatchers::ProgressSink>,
    progress_scope: String,
    run_end: RunEnd,
    /// `None` for a flow that is the producer alone.
    post: Option<PostProducer>,
}

/// What the finalizer needs to run the blocking nodes behind the producer
/// once the stream has settled.
struct PostProducer {
    compiled: Arc<CompiledFlow>,
    adapters: Arc<AdapterRegistry>,
    ctx: ExecutionContext,
    producer_run_idx: usize,
    /// Stream chain positions: they ran as part of the stream.
    chain: Vec<usize>,
    outputs: Vec<Option<Arc<FlowEnvelope>>>,
    active_by_pos: Vec<Option<HashSet<String>>>,
}

async fn finalize_streaming_flow(
    execution_id: i64,
    mut envelope_stream: BoxStream<'static, Result<EnvelopeDelta>>,
    outbound_tx: mpsc::Sender<Result<EnvelopeDelta>>,
    outcome_tx: oneshot::Sender<FlowExecutionOutcome>,
    cancel: CancellationToken,
    mut inputs: FinalizerInputs,
) {
    let mut error: Option<String> = None;
    let mut cancelled = false;
    let mut text_buf = String::new();
    let mut reasoning_buf = String::new();
    let mut io_answer: Option<serde_json::Value> = None;
    let mut last_finish: Option<FinishReason> = None;
    let mut last_usage: Option<TokenUsage> = None;
    let mut last_perf: Option<GenPerf> = None;
    // Stage 3d Krok 2c-2: audio path agregator. Audio chunki z chain
    // (np. tts_stream_bridge) - outcome.payload to Empty (klient
    // skonsumował bytes przez SSE), ale finish_reason agregowany
    // dla wire trailers.
    let mut last_audio_finish: Option<FinishReason> = None;
    let mut audio_chunks_emitted: usize = 0;
    // The plain streaming flow has exactly one producer step, so one flag for
    // the whole finalizer is the per-step scope here.
    let mut first_token_emitted = false;
    let producer_attempt_started = Instant::now();

    'main: loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                cancelled = true;
                break 'main;
            }
            delta = envelope_stream.next() => match delta {
                Some(Ok(EnvelopeDelta::Llm(c))) => {
                    if !first_token_emitted && chunk_carries_first_token(&c) {
                        first_token_emitted = true;
                        inputs.progress.emit(
                            &inputs.progress_scope,
                            crate::flow_engine::dispatchers::ProgressEvent::FirstToken {
                                node_id: inputs.producer_node_id.clone(),
                            },
                        );
                    }
                    if !c.text_delta.is_empty() {
                        text_buf.push_str(&c.text_delta);
                    }
                    if let Some(r) = &c.reasoning_delta {
                        reasoning_buf.push_str(r);
                    }
                    if let Some(fr) = c.finish_reason {
                        last_finish = Some(fr);
                    }
                    if let Some(u) = c.usage.as_ref() {
                        last_usage = Some(*u);
                        if inputs.progress.wants_io() {
                            inputs.progress.emit(
                                &inputs.progress_scope,
                                crate::flow_engine::dispatchers::ProgressEvent::NodeModel {
                                    node_id: inputs.producer_node_id.clone(),
                                    requested: None,
                                    served: c.model.clone(),
                                    prompt_tokens: Some(u.prompt_tokens),
                                    completion_tokens: Some(u.completion_tokens),
                                },
                            );
                        }
                    }
                    if let Some(p) = c.perf {
                        last_perf = Some(p);
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            cancelled = true;
                            break 'main;
                        }
                        send_res = outbound_tx.send(Ok(EnvelopeDelta::Llm(c))) => {
                            if send_res.is_err() {
                                // The consumer dropped the stream: nobody will
                                // read another delta, so cancel instead of
                                // grinding through the rest of the flow.
                                cancel.cancel();
                                cancelled = true;
                                break 'main;
                            }
                        }
                    }
                }
                Some(Ok(EnvelopeDelta::Audio(a))) => {
                    audio_chunks_emitted += 1;
                    if let Some(fr) = a.finish_reason {
                        last_audio_finish = Some(fr);
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            cancelled = true;
                            break 'main;
                        }
                        send_res = outbound_tx.send(Ok(EnvelopeDelta::Audio(a))) => {
                            if send_res.is_err() {
                                // The consumer dropped the stream: nobody will
                                // read another delta, so cancel instead of
                                // grinding through the rest of the flow.
                                cancel.cancel();
                                cancelled = true;
                                break 'main;
                            }
                        }
                    }
                }
                Some(Err(e)) => {
                    error = Some(format!("{e}"));
                    // Błąd MUSI dotrzeć do konsumenta strumienia - bez forwardu
                    // klient widzi czysty EOF z zerem chunków ("pusta odpowiedź")
                    // zamiast komunikatu błędu. Outcome i tak niesie error, ale
                    // outcome konsumuje tylko finalizer logging, nie wire.
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            cancelled = true;
                        }
                        send_res = outbound_tx.send(Err(e)) => {
                            let _ = send_res;
                        }
                    }
                    break 'main;
                }
                None => break 'main,
            }
        }
    }

    // Stage 3d Krok 2c-2 fix: outcome shape zależny od końcowego kind'u
    // strumienia. Audio path (chain skończony przez tts_stream_bridge)
    // emit'uje bytes przez SSE - outcome.payload = Empty (bytes już
    // skonsumowane przez klienta, nie ma sensu duplikować w outcome).
    // LLM path agreguje text/reasoning do final_envelope.
    let is_audio_path = audio_chunks_emitted > 0;
    let mut final_envelope: FlowEnvelope = (*inputs.producer_input_envelope).clone();
    if is_audio_path {
        final_envelope.payload = FlowValue::Empty;
        // Audio path nie dopisuje assistant message - głos czytał
        // odpowiedź LLM, ale w envelope kontekstowym text już szedł
        // przez chain (tts_stream_bridge konsumował) lub został
        // pochłonięty wewnątrz bridge. Brak text_buf do append'u.
    } else {
        // A turn that records an assistant must also record the user that
        // prompted it: the prompt lives only in the payload, overwritten on the
        // next line (`LlmNodeAdapter::payload_user_message`).
        if let Some(user) =
            crate::flow_engine::node_adapters::llm::LlmNodeAdapter::payload_user_message(
                &final_envelope,
                &final_envelope.context.messages,
            )
        {
            final_envelope.context.messages.push(user);
        }
        final_envelope.payload = FlowValue::Text(text_buf.clone());
        let mut assistant = ChatMessage::assistant(text_buf);
        assistant.reasoning_content = (!reasoning_buf.is_empty()).then_some(reasoning_buf);
        // The step records the turn in the shape every other model step uses,
        // so the reasoning stays a field of its own instead of prose around
        // the answer that a reader of the log would have to split again.
        if inputs.progress.wants_io() {
            io_answer = serde_json::to_value(&assistant).ok();
        }
        final_envelope.context.messages.push(assistant);
    }

    let producer_duration_ms = producer_attempt_started.elapsed().as_millis() as u64;
    let producer_usage = last_usage.unwrap_or_default();
    // The producer always ran (its stream was being consumed), so a cancel is
    // an interrupted execution, not a gate-out. §3.11 A reserves `Skipped` for
    // nodes that never executed because a branch was gated off; using it here
    // would mislabel a producer that did work. Cancel/error both map to Error.
    let producer_status = if cancelled {
        TraceStatus::Error {
            message: "cancelled".into(),
        }
    } else if let Some(e) = error.clone() {
        TraceStatus::Error { message: e }
    } else {
        TraceStatus::Ok
    };
    // §3.11 C - producer NodeFinished once the stream settles.
    if inputs.progress.wants_io() {
        let answer = match (io_answer, &error) {
            (Some(mut turn), Some(message)) => {
                turn["error"] = serde_json::Value::String(message.clone());
                serde_json::to_string_pretty(&turn).unwrap_or_default()
            }
            (Some(turn), None) => serde_json::to_string_pretty(&turn).unwrap_or_default(),
            (None, Some(message)) => format!("[error] {message}"),
            (None, None) => String::new(),
        };
        inputs.progress.emit(
            &inputs.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::NodeIo {
                node_id: inputs.producer_node_id.clone(),
                input: None,
                output: Some(crate::events::step_io::limit_side(answer)),
            },
        );
    }
    {
        let label = match &producer_status {
            TraceStatus::Ok => "ok",
            TraceStatus::Error { .. } => "error",
            TraceStatus::Skipped => "skipped",
        };
        inputs.progress.emit(
            &inputs.progress_scope,
            crate::flow_engine::dispatchers::ProgressEvent::NodeFinished {
                node_id: inputs.producer_node_id.clone(),
                status: label.to_string(),
            },
        );
    }
    inputs.trace.push(TraceStep {
        node_id: inputs.producer_node_id.clone(),
        node_type: inputs.producer_node_type.clone(),
        started_at_ms: inputs.producer_step_started,
        duration_ms: producer_duration_ms,
        status: producer_status,
        usage: if producer_usage == TokenUsage::default() {
            None
        } else {
            Some(producer_usage)
        },
    });

    // The blocking nodes behind the producer see the settled answer; what the
    // last of them wrote into `meta` (a verdict on the answer) is part of the
    // outcome, while the payload stays the answer the client was streamed.
    if let Some(post) = inputs.post.take().filter(|_| !cancelled && error.is_none() && !is_audio_path) {
        let PostProducer {
            compiled,
            adapters,
            ctx,
            producer_run_idx,
            chain,
            mut outputs,
            mut active_by_pos,
        } = post;
        let settled = Arc::new(final_envelope.clone());
        active_by_pos[producer_run_idx] =
            compute_active_ports(&compiled, adapters.as_ref(), producer_run_idx, &settled);
        outputs[producer_run_idx] = Some(settled);
        error = run_post_producer_nodes(
            &compiled,
            adapters.as_ref(),
            &ctx,
            producer_run_idx,
            &chain,
            &mut outputs,
            &mut active_by_pos,
            &mut inputs.trace,
        )
        .await;
        let last = outputs[producer_run_idx + 1..]
            .iter()
            .enumerate()
            .rev()
            .find(|(offset, output)| output.is_some() && !chain.contains(&(producer_run_idx + 1 + offset)))
            .and_then(|(_, output)| output.as_ref());
        if let Some(last) = last.filter(|_| error.is_none()) {
            final_envelope
                .meta
                .extend(last.meta.iter().map(|(key, value)| (key.clone(), value.clone())));
        }
    }

    let aggregate_usage = aggregate_usage(&inputs.trace);
    let total_latency_ms = inputs.started.elapsed().as_millis() as i64;
    // finish_reason priority: cancel/error > audio_finish (chain
    // terminal) > llm_finish > Stop default.
    let finish_reason = if cancelled {
        FinishReason::Cancelled
    } else if error.is_some() {
        FinishReason::Error
    } else if is_audio_path {
        last_audio_finish.unwrap_or(FinishReason::Stop)
    } else {
        last_finish.unwrap_or(FinishReason::Stop)
    };

    // The end of the run is announced BEFORE the client's stream closes and
    // before the outcome is persisted: the client's next request on this
    // session scope rebinds it, and persisting is a database write the next
    // run must not be able to overtake.
    inputs
        .run_end
        .finish(run_status(finish_reason, error.is_some() || cancelled));
    drop(outbound_tx);

    let outcome = FlowExecutionOutcome {
        final_envelope,
        trace: inputs.trace,
        usage: aggregate_usage,
        model: inputs.usage_sink.model(),
        perf: last_perf,
        finish_reason,
        total_latency_ms,
        error: error.clone().or(if cancelled {
            Some("cancelled".into())
        } else {
            None
        }),
    };

    persist_execution(
        &inputs.db,
        execution_id,
        &outcome,
        inputs.settle.has_private_documents(),
    )
    .await;
    let _ = outcome_tx.send(outcome);
}

/// Deterministic inbound envelope for the io-mapping scope (§3.12). For a
/// single-input node it is that input; for a fan-in node (combine/output) it is
/// the input with the lowest `from_node_id`, mirroring combine's own merge
/// ordering (`combine.rs` sorts by `from_node_id`) so the same flow always
/// evaluates io-mapping against the same branch. Returns `None` for the trigger
/// (no inputs), where the caller falls back to the flow's initial envelope.
fn io_mapping_inbound(inputs: &[NodeInput]) -> Option<&FlowEnvelope> {
    inputs
        .iter()
        .min_by(|a, b| a.from_node_id.cmp(&b.from_node_id))
        .map(|i| i.envelope.as_ref())
}

/// Czy node ma ≥1 żywą krawędź wejściową (poprzednik z outputem i aktywnym
/// portem). Node bez żadnej krawędzi wejściowej (trigger) jest zawsze żywy.
/// Używane przez streaming topo loop - blocking scheduler liczy żywe krawędzie
/// inkrementalnie w `live_inputs`.
fn node_has_live_input(
    compiled: &CompiledFlow,
    run_idx: usize,
    outputs: &[Option<Arc<FlowEnvelope>>],
    active_ports: &[Option<HashSet<String>>],
) -> bool {
    // A region's back edge feeds its entry from inside the region, never
    // from a branch the scheduler resolved: an entry with no other edge is a
    // source, like the trigger.
    let mut edges = compiled.incoming_edges_per_pos[run_idx]
        .iter()
        .map(|&edge_idx| &compiled.definition.edges[edge_idx])
        .filter(|edge| !edge.is_loop_back())
        .peekable();
    if edges.peek().is_none() {
        return true;
    }
    edges.any(|edge| {
        let Some(raw_from) = compiled.run_idx_by_id.get(edge.from.as_str()).copied() else {
            return false;
        };
        // Contraction: an edge out of a region member (the exit) reads the
        // region's output, stored at the entry slot - same remap `build_inputs`
        // applies, so liveness and input resolution agree on a region producer.
        let from_pos = compiled.contracted_producer_pos(raw_from);
        if outputs.get(from_pos).map(|o| o.is_none()).unwrap_or(true) {
            return false;
        }
        match active_ports.get(from_pos).and_then(|p| p.as_ref()) {
            None => true,
            Some(set) => set.contains(&edge.from_port),
        }
    })
}

/// Buduje inputs node'a z outputów poprzedników. Krawędź wchodzi do inputs
/// tylko gdy poprzednik ma output ORAZ jej port źródłowy jest aktywny w
/// `active_ports[from_pos]` (§3.11 A) - bez tego filtra envelope z martwej
/// krawędzi (np. trigger.audio przy payloadzie Text) wyciekałby do fan-in
/// node'ów, bo producent (trigger) wykonał się i ma output.
fn build_inputs(
    compiled: &CompiledFlow,
    run_idx: usize,
    outputs: &[Option<Arc<FlowEnvelope>>],
    active_ports: &[Option<HashSet<String>>],
) -> Vec<NodeInput> {
    let edges = &compiled.incoming_edges_per_pos[run_idx];
    edges
        .iter()
        .filter_map(|&edge_idx| {
            let edge = &compiled.definition.edges[edge_idx];
            let raw_from = compiled.run_idx_by_id.get(edge.from.as_str()).copied()?;
            // Contraction: an edge out of a region member (the exit) reads the
            // region's output, which is stored at the entry slot - the same
            // owner remap the dependency graph applies.
            let from_pos = compiled.contracted_producer_pos(raw_from);
            let envelope = outputs.get(from_pos)?.clone()?;
            let is_live = match active_ports.get(from_pos).and_then(|p| p.as_ref()) {
                // None = wszystkie porty producenta aktywne (default adaptera).
                None => true,
                Some(set) => set.contains(&edge.from_port),
            };
            if !is_live {
                return None;
            }
            Some(NodeInput {
                from_node_id: edge.from.clone(),
                from_port: edge.from_port.clone(),
                envelope,
            })
        })
        .collect()
}

/// The answer of a flow: the output of its `flow_result` block when one ran,
/// otherwise of the block that comes last in the execution order. With
/// parallel branches "last" is an accident of their lengths, which is what the
/// marker block is for.
fn pick_final_envelope(
    compiled: &CompiledFlow,
    outputs: &[Option<Arc<FlowEnvelope>>],
    initial: &Arc<FlowEnvelope>,
) -> FlowEnvelope {
    use crate::flow_engine::node_adapters::flow_result::NODE_TYPE as RESULT;
    let marked = compiled
        .execution_order
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, def)| compiled.definition.nodes[**def].node_type == RESULT)
        .find_map(|(pos, _)| outputs.get(pos).and_then(|slot| slot.as_ref()));
    if let Some(env) = marked {
        return (**env).clone();
    }
    for slot in outputs.iter().rev() {
        if let Some(env) = slot {
            return (**env).clone();
        }
    }
    (**initial).clone()
}

fn take_node_usage(ctx: &ExecutionContext, node_id: &str) -> Option<TokenUsage> {
    let drained = ctx.usage_sink.drain();
    let mut total = TokenUsage::default();
    let mut found = false;
    for (id, u) in drained {
        if id == node_id {
            total.add(&u);
            found = true;
        } else {
            // Re-rejestrujemy (niezgodność node_id zostawiamy następnemu
            // krokowi) - defensywnie, w praktyce drain idzie zaraz po
            // execute() więc 1 wpis w typowym przypadku.
            ctx.usage_sink.record(id, u);
        }
    }
    if found {
        Some(total)
    } else {
        None
    }
}

fn aggregate_usage(trace: &[TraceStep]) -> TokenUsage {
    let mut total = TokenUsage::default();
    for step in trace {
        if let Some(u) = step.usage.as_ref() {
            total.add(u);
        }
    }
    total
}

/// Returns the freshly created `flow_executions` id, or `0` as a sentinel for
/// runs that intentionally skip the audit row:
///   - synthetic flows (Universal Flow Gateway, `flow_id` empty) are ephemeral
///     and not present in `flows`, so an FK-bound insert would fail;
///   - light-mode runs (loop iterations / map elements, §3.5 blocks 1/2) carry
///     a real `flow_id` but must NOT insert a row per iteration/element - their
///     accounting lives in the agent run log and the parent's `TraceStep`.
/// `persist_execution` honours the same `0` sentinel and skips the update.
///
/// The row is stamped with the run's provenance (§2.5) read off the CONTEXT
/// struct fields - `ctx.origin` / `ctx.actor_*` / `ctx.correlation_id`, minted
/// by the entry point after authorization. Never off `envelope.meta`, which any
/// node (including a WASM addon block deserializing a whole envelope from guest
/// memory) can rewrite: §3 invariant 1.
async fn create_execution_record(
    db: &DbPool,
    flow_id: &str,
    ctx: &ExecutionContext,
) -> Result<i64> {
    if flow_id.is_empty() || ctx.light {
        return Ok(0);
    }
    let pool = db.clone();
    let flow_id = flow_id.to_string();
    let request_id = ctx.request_id.clone();
    let parent_execution_id = ctx.parent_execution_id;
    let origin = ctx.origin.as_str();
    let actor_kind = ctx.actor_kind.as_str();
    let actor_id = ctx.actor_id.clone();
    let actor_user_id = ctx.actor_user_id.clone();
    let correlation_id = ctx.correlation_id.clone();
    let id = tokio::task::spawn_blocking(move || {
        repository::create_flow_execution(
            &pool,
            &NewFlowExecution {
                flow_id: &flow_id,
                request_id: &request_id,
                status: "running",
                parent_execution_id,
                origin,
                actor_kind,
                actor_id: actor_id.as_deref(),
                actor_user_id: actor_user_id.as_deref(),
                correlation_id: correlation_id.as_deref(),
            },
        )
    })
    .await??;
    // Whoever bounds the run from outside finds its audit row through this.
    ctx.settle.publish(id);
    Ok(id)
}

/// `envelope.variables` key a flow can write (via any node's existing
/// `output_mapping`, §3.12 - no new UI needed) to attach domain-specific
/// metadata about what the run analyzed to its `flow_executions` row
/// (migration v139, `result_metadata_json`). Deliberately NOT
/// `envelope.meta`: that channel is engine plumbing writable by any node
/// including a WASM addon deserializing a whole envelope from guest memory
/// (see `create_execution_record`'s provenance note), so it cannot carry data
/// meant to be trusted as this run's own reported result. `variables` is the
/// channel already documented as "user-facing flow variables"
/// (`flow_engine::envelope::FlowEnvelope::variables`).
/// Non-object/array values (string/number/bool) are still accepted - the
/// column is opaque JSON, not a schema.
pub const RESULT_METADATA_VARIABLE: &str = "result_metadata";

async fn persist_execution(
    db: &DbPool,
    execution_id: i64,
    outcome: &FlowExecutionOutcome,
    private_documents: bool,
) {
    // execution_id == 0 = no audit row was created (synthetic or light run -
    // see create_execution_record). Nothing to update.
    if execution_id == 0 {
        return;
    }
    let pool = db.clone();
    // A run its SLA policy timed out stops on the cancel token the timeout fired,
    // which looks like a cancellation; the caller cancelled nothing.
    let timed_out = crate::flow_engine::sla_admission::repository_timed_out::take(execution_id);
    let status = if timed_out {
        "error"
    } else if outcome.finish_reason == FinishReason::Cancelled {
        "cancelled"
    } else if outcome.error.is_some() {
        "error"
    } else {
        "completed"
    };
    // A provider error may quote a prompt. Preserve the step, timing and
    // accounting, but keep the message out of the execution log.
    let mut trace = std::borrow::Cow::Borrowed(outcome.trace.as_slice());
    if private_documents
        && trace
            .iter()
            .any(|s| matches!(s.status, TraceStatus::Error { .. }))
    {
        for step in trace.to_mut() {
            if let TraceStatus::Error { message } = &mut step.status {
                *message = "private document processing failed".to_owned();
            }
        }
    }
    let log_json = serde_json::to_string(&trace).unwrap_or_else(|_| "[]".into());
    let total_ms = outcome.total_latency_ms;
    let total_tokens = outcome.usage.total_tokens as i64;
    // The model is only known once the run is over - `UsageSink` records it at
    // request-build time inside the LLM node. A flow that called no model keeps
    // it NULL rather than inheriting a routing hint it never used.
    let model = outcome.model.clone();
    // Same story as `model`: only known once the flow finished producing it,
    // so it is read off the final envelope, not `ctx`, and serialized to the
    // TEXT column verbatim.
    let result_metadata = outcome
        .final_envelope
        .variables
        .get(RESULT_METADATA_VARIABLE)
        .filter(|_| !private_documents)
        .map(io_mapping::variable_to_json)
        .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "null".into()));
    let _ = tokio::task::spawn_blocking(move || {
        repository::update_flow_execution(
            &pool,
            execution_id,
            status,
            model.as_deref(),
            Some(&log_json),
            Some(total_ms),
            Some(total_tokens),
            result_metadata.as_deref(),
        )
    })
    .await;
}

#[cfg(test)]
mod concurrent_executor_tests {
    //! Dataflow scheduler: fan-out z dowolnego noda lecą równolegle, a node z
    //! N wejściami (`combine`/`output`) jest naturalną barierą.
    use super::execute_blocking;
    use crate::db::DbPool;
    use crate::flow_engine::cache::CompiledFlow;
    use crate::flow_engine::envelope::TraceStatus;
    use crate::flow_engine::envelope::{
        FinishReason, FlowEnvelope, FlowExecutionOutcome, FlowValue, NodeInput,
    };
    use crate::flow_engine::node_adapter::{
        test_support::stub_ctx, AdapterRegistry, ExecutionContext, NodeAdapter, PortSpec,
    };
    use crate::flow_engine::node_adapters::{
        CombineNodeAdapter, ConditionNodeAdapter, OutputNodeAdapter, TriggerNodeAdapter,
    };
    use crate::flow_engine::types::{FlowDataType, FlowNode};
    use anyhow::{anyhow, Result};
    use async_trait::async_trait;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Adapter który śpi `config.sleep_ms` (timer, nie blocking) i zwraca
    /// Text(node.id). `config.fail=true` → błąd (test fail-fast). Sleepy z
    /// równolegle odpalonych gałęzi nakładają się czasowo, więc wall-clock
    /// dowodzi współbieżności nawet na single-thread runtime.
    struct SleepAdapter;
    #[async_trait]
    impl NodeAdapter for SleepAdapter {
        fn node_type(&self) -> &str {
            "sleep"
        }
        fn input_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("in", FlowDataType::Any)]
        }
        fn output_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("full", FlowDataType::Text)]
        }
        async fn execute(
            &self,
            node: &FlowNode,
            inputs: &[NodeInput],
            _ctx: &ExecutionContext,
        ) -> Result<FlowEnvelope> {
            if node
                .config
                .get("fail")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                return Err(anyhow!("boom from {}", node.id));
            }
            let ms = node
                .config
                .get("sleep_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            // Passthrough envelope (preserves variables travelling with it),
            // payload overwritten with the node id - like real adapters that
            // clone their input rather than discarding the data channel.
            let mut out = inputs
                .first()
                .map(|i| (*i.envelope).clone())
                .unwrap_or_else(FlowEnvelope::empty);
            out.payload = FlowValue::Text(node.id.clone());
            Ok(out)
        }
    }

    fn registry() -> Arc<AdapterRegistry> {
        let mut r = AdapterRegistry::new();
        r.register(Arc::new(TriggerNodeAdapter::new()));
        r.register(Arc::new(OutputNodeAdapter::new()));
        r.register(Arc::new(CombineNodeAdapter::new()));
        r.register(Arc::new(ConditionNodeAdapter::new()));
        r.register(Arc::new(crate::flow_engine::node_adapters::ActivityResultNodeAdapter::new()));
        r.register(Arc::new(crate::flow_engine::node_adapters::FlowResultNodeAdapter::new()));
        r.register(Arc::new(SleepAdapter));
        Arc::new(r)
    }

    /// Zwraca status node'a z trace wyniku (None gdy node nie pojawił się w
    /// trace - np. nie został spawnowany ani oznaczony Skipped).
    fn node_status<'a>(
        outcome: &'a FlowExecutionOutcome,
        node_id: &str,
    ) -> Option<&'a TraceStatus> {
        outcome
            .trace
            .iter()
            .find(|s| s.node_id == node_id)
            .map(|s| &s.status)
    }

    fn db() -> DbPool {
        let pool = crate::db::init(Path::new(":memory:")).expect("in-memory db");
        // `execute_blocking` writes a `flow_executions` row FK-bound to `flows(id)`;
        // seed the flow these tests compile under id "0" so the log write succeeds.
        {
            let conn = pool.write().expect("db lock");
            conn.execute(
                "INSERT INTO flows (id, name, flow_json, status) VALUES ('0', 'test', '{}', 'active')",
                [],
            )
            .expect("seed flow");
        }
        pool
    }

    async fn run(json: &str) -> FlowExecutionOutcome {
        run_with_db(json, db()).await
    }

    /// Runs `json` against a pre-built db. Timing-sensitive tests build the db
    /// outside the timed region (running the full migration suite on a fresh
    /// in-memory db costs ~100ms, which would otherwise dominate the measurement).
    async fn run_with_db(json: &str, db: DbPool) -> FlowExecutionOutcome {
        let reg = registry();
        let compiled = Arc::new(CompiledFlow::from_json("0", json, &reg).expect("compile"));
        execute_blocking(db, compiled, FlowEnvelope::empty(), stub_ctx(), reg)
            .await
            .expect("exec")
    }

    #[tokio::test]
    async fn failed_activity_result_cannot_be_ignored_by_continue_on_error() {
        let graph = serde_json::json!({"nodes":[
            {"id":"t","type":"trigger","config":{"continue_on_error":true}},
            {"id":"result","type":"activity_result","config":{"result_expression":"{'outcome':'Completed'}"}}
        ],"edges":[{"from":"t","to":"result","from_port":"text","to_port":"in"}]});
        let outcome = run(&graph.to_string()).await;
        assert!(outcome.error.is_some());
        assert_eq!(outcome.finish_reason, FinishReason::Error);
    }

    /// Wall-clock budget of everything that is NOT the sleeping: compiling the
    /// graph, opening the db, scheduling. Measured rather than guessed, because
    /// a fixed threshold small enough to prove concurrency on a fast machine is
    /// a threshold that fails on a loaded one - which is exactly how the
    /// previous version of these two tests spent its life red without ever
    /// pointing at a real defect.
    async fn fanout_overhead(json_zero_sleep: &str) -> Duration {
        let start = Instant::now();
        let _ = run_with_db(json_zero_sleep, db()).await;
        start.elapsed()
    }

    #[tokio::test]
    async fn fanout_branches_run_concurrently_and_combine_waits() {
        // trigger → a + b → combine → output. Combine seeing both results is
        // the proof that it waited for the slower branch (a barrier); the
        // timing is the proof that the two did not queue behind each other.
        const SLEEP_MS: u64 = 400;
        let graph = |ms: u64| {
            format!(
                r#"{{
            "nodes":[
                {{"id":"t","type":"trigger","config":{{}}}},
                {{"id":"a","type":"sleep","config":{{"sleep_ms":{ms}}}}},
                {{"id":"b","type":"sleep","config":{{"sleep_ms":{ms}}}}},
                {{"id":"c","type":"combine","config":{{}}}},
                {{"id":"o","type":"output","config":{{}}}}
            ],
            "edges":[
                {{"from":"t","to":"a","from_port":"text","to_port":"in"}},
                {{"from":"t","to":"b","from_port":"text","to_port":"in"}},
                {{"from":"a","to":"c","from_port":"full","to_port":"in"}},
                {{"from":"b","to":"c","from_port":"full","to_port":"in"}},
                {{"from":"c","to":"o","from_port":"full","to_port":"text"}}
            ]
        }}"#
            )
        };

        let overhead = fanout_overhead(&graph(0)).await;
        let db = db();
        let start = Instant::now();
        let outcome = run_with_db(&graph(SLEEP_MS), db).await;
        let elapsed = start.elapsed();

        // Concurrent ≈ one sleep, sequential ≈ two. Half-way between them is the
        // only threshold that separates the two answers without also measuring
        // how busy the machine is.
        let sleeping = elapsed.saturating_sub(overhead);
        assert!(
            sleeping < Duration::from_millis(SLEEP_MS + SLEEP_MS / 2),
            "branches must run concurrently: {sleeping:?} of sleeping for two \
             {SLEEP_MS}ms branches (overhead {overhead:?}, total {elapsed:?})"
        );
        let text = outcome.final_envelope.payload.as_text().unwrap_or("");
        assert!(text.contains("a"), "combine missing branch a: {text:?}");
        assert!(text.contains("b"), "combine missing branch b: {text:?}");
        assert_eq!(outcome.finish_reason, FinishReason::Stop);
    }

    /// Wykonuje `json` z initial payloadem Text(`input_text`) - pozwala
    /// condition (`field:"input"`) zdecydować gałąź deterministycznie.
    async fn run_with_input(json: &str, input_text: &str) -> FlowExecutionOutcome {
        let reg = registry();
        let compiled = Arc::new(CompiledFlow::from_json("0", json, &reg).expect("compile"));
        let mut initial = FlowEnvelope::empty();
        initial.payload = FlowValue::Text(input_text.into());
        execute_blocking(db(), compiled, initial, stub_ctx(), reg)
            .await
            .expect("exec")
    }

    /// Node zasilany jednocześnie przez gałąź Skipped i gałąź żywą NADAL się
    /// wykonuje (≥1 żywa krawędź wejściowa). combine traktuje Skipped jako
    /// nieobecne wejście.
    #[tokio::test]
    async fn node_fed_by_skipped_and_live_branch_still_runs() {
        // trigger → live(sleep) + cond. cond.true → dead_in (Skipped, bo input
        // != "go"). combine zbiera live + dead_in: dead_in Skipped, live żywy
        // ⇒ combine wykonuje się z samym live.
        let json = r#"{
            "nodes":[
                {"id":"t","type":"trigger","config":{}},
                {"id":"live","type":"sleep","config":{}},
                {"id":"cond","type":"condition","config":{"field":"input","operator":"equals","value":"go"}},
                {"id":"dead_in","type":"sleep","config":{}},
                {"id":"c","type":"combine","config":{}},
                {"id":"o","type":"output","config":{}}
            ],
            "edges":[
                {"from":"t","to":"live","from_port":"text","to_port":"in"},
                {"from":"t","to":"cond","from_port":"text","to_port":"in"},
                {"from":"cond","to":"dead_in","from_port":"true","to_port":"in"},
                {"from":"live","to":"c","from_port":"full","to_port":"in"},
                {"from":"dead_in","to":"c","from_port":"full","to_port":"in"},
                {"from":"c","to":"o","from_port":"full","to_port":"text"}
            ]
        }"#;
        let outcome = run_with_input(json, "nope").await;
        assert_eq!(node_status(&outcome, "live"), Some(&TraceStatus::Ok));
        assert_eq!(
            node_status(&outcome, "dead_in"),
            Some(&TraceStatus::Skipped)
        );
        assert_eq!(
            node_status(&outcome, "c"),
            Some(&TraceStatus::Ok),
            "combine must run with the single live input: {:?}",
            outcome.trace
        );
        // combine widzi tylko żywe wejście (Skipped nie ma output).
        assert_eq!(outcome.final_envelope.payload.as_text(), Some("live"));
        assert_eq!(outcome.finish_reason, FinishReason::Stop);
    }

    fn run_finished_statuses(
        capture: &crate::flow_engine::node_adapter::test_support::CapturingProgress,
    ) -> Vec<String> {
        capture
            .events()
            .into_iter()
            .filter_map(|(_, e)| match e {
                crate::flow_engine::dispatchers::ProgressEvent::RunFinished { status, .. } => {
                    Some(status)
                }
                _ => None,
            })
            .collect()
    }

    /// The run future being dropped - the dispatcher's one-hour timeout, an
    /// aborted task - still closes the run, as cancelled, exactly once.
    #[tokio::test]
    async fn a_dropped_run_future_closes_the_run_as_cancelled() {
        use crate::flow_engine::node_adapter::test_support::CapturingProgress;
        let json = r#"{"nodes":[
            {"id":"t","type":"trigger","config":{}},
            {"id":"s","type":"sleep","config":{"sleep_ms":60000}}
        ],"edges":[{"from":"t","to":"s","from_port":"text","to_port":"in"}]}"#;
        let reg = registry();
        let compiled = Arc::new(CompiledFlow::from_json("0", json, &reg).expect("compile"));
        let capture = Arc::new(CapturingProgress::new());
        let mut ctx = stub_ctx();
        ctx.progress = capture.clone();
        let run = execute_blocking(db(), compiled, FlowEnvelope::empty(), ctx, reg);
        let timed_out = tokio::time::timeout(Duration::from_millis(300), run).await;
        assert!(timed_out.is_err(), "the run must still be going");
        assert_eq!(run_finished_statuses(&capture), vec!["cancelled"]);
    }

}

#[cfg(test)]
mod loop_region_tests {
    //! Inline loop region: a marked sub-DAG executed inline over ONE evolving
    //! envelope by the executor, with a single `loop_back` edge closing the
    //! cycle. The region runner stops on a final assistant turn without tool
    //! calls, honours the iteration budget + cancel, and accumulates
    //! conversation history across iterations.
    use super::execute_blocking;
    use crate::db::DbPool;
    use crate::flow_engine::cache::CompiledFlow;
    use crate::flow_engine::envelope::{
        ChatMessage, FlowEnvelope, FlowExecutionOutcome, FlowValue, LlmToolCall,
        NodeInput,
    };
    use crate::flow_engine::node_adapter::{
        test_support::stub_ctx, AdapterRegistry, ExecutionContext, NodeAdapter, PortSpec,
    };
    use crate::flow_engine::node_adapters::{OutputNodeAdapter, TriggerNodeAdapter};
    use crate::flow_engine::types::{FlowDataType, FlowNode};
    
    use anyhow::Result;
    use async_trait::async_trait;
    use serde_json::json;
    use std::path::Path;
    use std::sync::Arc;

    /// Agent-iteration test double. Each run increments `meta.iter`, appends an
    /// assistant message, and - until `meta.iter` reaches `stop_at` - gives that
    /// assistant message a tool call so the loop keeps going. At `stop_at` the
    /// assistant message has NO tool calls (the agent's final answer), which is
    /// the region's structural stop signal. History accumulates in
    /// `context.messages`.
    struct AgentBodyAdapter {
        stop_at: i64,
        mute_final: bool,
    }

    #[async_trait]
    impl NodeAdapter for AgentBodyAdapter {
        fn node_type(&self) -> &str {
            "region_test_body"
        }
        fn input_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("in", FlowDataType::Any)]
        }
        fn output_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("full", FlowDataType::Any)]
        }
        async fn execute(
            &self,
            _node: &FlowNode,
            inputs: &[NodeInput],
            ctx: &ExecutionContext,
        ) -> Result<FlowEnvelope> {
            let mut env = inputs
                .first()
                .map(|i| (*i.envelope).clone())
                .unwrap_or_else(|| (*ctx.initial_envelope).clone());
            let n = env.meta.get("iter").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
            env.meta.insert("iter".into(), serde_json::Value::from(n));

            // A grace pass (loop_final_pass) always answers without tools.
            let final_pass = env
                .meta
                .get("loop_final_pass")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // `mute_final` stands for a model that answers the grace pass with
            // a tool call the server stripped: an empty assistant turn.
            let text = if final_pass && self.mute_final {
                String::new()
            } else {
                format!("turn {n}")
            };
            let mut msg = ChatMessage::assistant(text.clone());
            if n < self.stop_at && !final_pass {
                msg.tool_calls = Some(vec![LlmToolCall {
                    id: format!("call-{n}"),
                    name: "search.run".into(),
                    arguments: "{}".into(),
                }]);
            }
            env.context.messages.push(msg);
            env.payload = FlowValue::Text(text);
            Ok(env)
        }
    }

    fn registry(stop_at: i64) -> Arc<AdapterRegistry> {
        registry_with(stop_at, false)
    }

    fn registry_with(stop_at: i64, mute_final: bool) -> Arc<AdapterRegistry> {
        let mut r = AdapterRegistry::new();
        r.register(Arc::new(TriggerNodeAdapter::new()));
        r.register(Arc::new(OutputNodeAdapter::new()));
        r.register(Arc::new(AgentBodyAdapter {
            stop_at,
            mute_final,
        }));
        Arc::new(r)
    }

    fn db() -> DbPool {
        let pool = crate::db::init(Path::new(":memory:")).expect("in-memory db");
        {
            let conn = pool.write().expect("db lock");
            conn.execute(
                "INSERT INTO flows (id, name, flow_json, status) VALUES ('0', 'test', '{}', 'active')",
                [],
            )
            .expect("seed flow");
        }
        pool
    }

    /// Flow: trigger → [region body] → output, with a loop_back edge body→body.
    /// The single-node region (entry == exit == body) is the minimal inline
    /// loop. `max`/`final_pass` configure the region via the entry node config.
    fn region_flow(max: i64, final_pass: bool) -> serde_json::Value {
        json!({
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "b", "type": "region_test_body", "region": "loop1",
                 "config": {"loop_max_iterations": max, "loop_final_pass": final_pass}},
                {"id": "o", "type": "output", "config": {"format": "text"}}
            ],
            "edges": [
                {"from": "t", "to": "b", "from_port": "text", "to_port": "in"},
                {"from": "b", "to": "b", "from_port": "full", "to_port": "in", "kind": "loop_back"},
                {"from": "b", "to": "o", "from_port": "full", "to_port": "text"}
            ]
        })
    }

    async fn run(flow: &serde_json::Value, stop_at: i64) -> FlowExecutionOutcome {
        let reg = registry(stop_at);
        let compiled =
            Arc::new(CompiledFlow::from_json("0", &flow.to_string(), &reg).expect("compile"));
        execute_blocking(db(), compiled, FlowEnvelope::empty(), stub_ctx(), reg)
            .await
            .expect("execute_blocking")
    }

    /// (b) the iteration budget caps the loop when the agent never finishes.
    #[tokio::test]
    async fn max_iterations_caps_the_loop() {
        // stop_at far above the budget → the body always emits tool calls.
        let outcome = run(&region_flow(4, false), 1000).await;
        assert_eq!(
            outcome
                .final_envelope
                .meta
                .get("loop_iterations")
                .and_then(|v| v.as_i64()),
            Some(4)
        );
        assert_eq!(
            outcome
                .final_envelope
                .meta
                .get("loop_exit_reason")
                .and_then(|v| v.as_str()),
            Some("max_iterations")
        );
    }

}

#[cfg(test)]
mod node_budget_tests {
    //! The per-node wall clock. A block that declares its own `timeout_secs`
    //! has to actually get it: `delegate_cli` accepts up to 86400 s and its own
    //! approval wait is 600 s on its own, so a hard-coded 600 s node budget
    //! guaranteed the node died first and reported a limit nobody configured.
    use super::*;
    use serde_json::json;

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "n1".into(),
            node_type: "delegate_cli".into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    #[test]
    fn a_declared_limit_is_capped_and_a_nonsense_one_is_ignored() {
        assert_eq!(
            node_timeout(&node(json!({"timeout_secs": u64::MAX}))).as_secs(),
            MAX_NODE_TIMEOUT_SECS,
            "config is operator input; without a ceiling a typo parks the slot forever"
        );
        for bogus in [json!("900"), json!(-5), json!(null)] {
            assert_eq!(
                node_timeout(&node(json!({"timeout_secs": bogus}))).as_secs(),
                NODE_TIMEOUT_SECS
            );
        }
    }

}

#[cfg(test)]
mod provenance_persistence_tests {
    //! §2.5 / §2.11 stage 1 - `flow_executions` has to answer "from where and
    //! who" on its own, without a second table.
    //!
    //! Every test here drives the PRODUCTION writer - `execute_blocking` →
    //! `create_execution_record` → `persist_execution` - and reads the row back
    //! through `repository::list_flow_executions_for_flow`. An `INSERT` written
    //! in a test body would prove only that the column accepts a value, never
    //! that the product supplies one.
    use super::execute_blocking;
    use crate::auth::actor::ActorKind;
    use crate::db::{repository, DbPool};
    use crate::flow_engine::cache::CompiledFlow;
    use crate::flow_engine::dispatcher::FlowOrigin;
    use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
    use crate::flow_engine::node_adapter::{
        test_support::stub_ctx, AdapterRegistry, ExecutionContext, NodeAdapter, PortSpec,
    };
    use crate::flow_engine::node_adapters::{OutputNodeAdapter, TriggerNodeAdapter};
    use crate::flow_engine::types::{FlowDataType, FlowNode};
    use anyhow::Result;
    use async_trait::async_trait;
    use serde_json::Value;
    use std::path::Path;
    use std::sync::Arc;

    const FLOW_ID: &str = "prov-flow";
    const MODEL: &str = "qwen3.5-0.8b";

    /// Stands in for the LLM node on the single behaviour that matters here: it
    /// registers the model it resolved with `UsageSink`, exactly where
    /// `LlmNodeAdapter` does. `persist_execution` reads it back off the outcome.
    struct ModelRecordingAdapter;

    #[async_trait]
    impl NodeAdapter for ModelRecordingAdapter {
        fn node_type(&self) -> &str {
            "model_call"
        }
        fn input_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("in", FlowDataType::Any)]
        }
        fn output_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("full", FlowDataType::Text)]
        }
        async fn execute(
            &self,
            node: &FlowNode,
            inputs: &[NodeInput],
            ctx: &ExecutionContext,
        ) -> Result<FlowEnvelope> {
            let model = node
                .config
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or(MODEL);
            ctx.usage_sink.record_model(model);
            let mut out = inputs
                .first()
                .map(|i| (*i.envelope).clone())
                .unwrap_or_else(FlowEnvelope::empty);
            out.payload = FlowValue::Text("answered".into());
            Ok(out)
        }
    }

    fn registry() -> Arc<AdapterRegistry> {
        let mut r = AdapterRegistry::new();
        r.register(Arc::new(TriggerNodeAdapter::new()));
        r.register(Arc::new(OutputNodeAdapter::new()));
        r.register(Arc::new(ModelRecordingAdapter));
        Arc::new(r)
    }

    fn db() -> DbPool {
        let pool = crate::db::init(Path::new(":memory:")).expect("in-memory db");
        {
            let conn = pool.write().expect("db lock");
            conn.execute(
                "INSERT INTO flows (id, name, flow_json, status) VALUES (?1, 'prov', '{}', 'active')",
                rusqlite::params![FLOW_ID],
            )
            .expect("seed flow");
        }
        pool
    }

    const FLOW_JSON: &str = r#"{
        "nodes":[
            {"id":"t","type":"trigger","config":{}},
            {"id":"m","type":"model_call","config":{"model":"qwen3.5-0.8b"}},
            {"id":"o","type":"output","config":{}}
        ],
        "edges":[
            {"from":"t","to":"m","from_port":"text","to_port":"in"},
            {"from":"m","to":"o","from_port":"full","to_port":"text"}
        ]
    }"#;

    /// Runs the flow on `pool` under `ctx` and hands back the persisted row.
    async fn run_and_read(
        pool: &DbPool,
        ctx: ExecutionContext,
        initial: FlowEnvelope,
    ) -> crate::db::models::DbFlowExecution {
        let reg = registry();
        let compiled =
            Arc::new(CompiledFlow::from_json(FLOW_ID, FLOW_JSON, &reg).expect("compile"));
        execute_blocking(pool.clone(), compiled, initial, ctx, reg)
            .await
            .expect("execute_blocking");
        let rows =
            repository::list_flow_executions_for_flow(pool, FLOW_ID, 10).expect("read executions");
        assert_eq!(rows.len(), 1, "exactly one audit row per top-level run");
        rows.into_iter().next().expect("row")
    }

    /// A service API key has no user behind it. The row must say so - deriving a
    /// user here would report an unattended integration call as a person's.
    #[tokio::test]
    async fn a_service_api_key_run_records_no_user_behind_the_key() {
        let pool = db();
        let mut ctx = stub_ctx();
        ctx.request_id = "req-api".into();
        ctx.origin = FlowOrigin::Api;
        ctx.actor_kind = ActorKind::ApiKey;
        ctx.actor_id = Some("key-77".into());
        ctx.actor_user_id = None;

        let row = run_and_read(&pool, ctx, FlowEnvelope::empty()).await;

        assert_eq!(row.origin.as_deref(), Some("api"));
        assert_eq!(row.actor_kind.as_deref(), Some("api_key"));
        assert_eq!(row.actor_id.as_deref(), Some("key-77"));
        assert_eq!(row.actor_user_id, None);
    }

    /// §3 invariant 1: the stamp is server-minted and unreachable from model
    /// output. `envelope.meta` is writable by every node - including an addon
    /// block that deserializes a whole envelope from guest memory - so a run
    /// arriving with a forged stamp in meta must still be recorded as what the
    /// entry point authorized.
    #[tokio::test]
    async fn envelope_meta_cannot_forge_the_stamp() {
        let pool = db();
        let mut ctx = stub_ctx();
        ctx.request_id = "req-real".into();
        ctx.origin = FlowOrigin::Addon;
        ctx.actor_kind = ActorKind::Addon;
        ctx.actor_id = Some("addon-notes".into());
        ctx.actor_user_id = None;
        ctx.correlation_id = Some("corr-real".into());

        let mut hostile = FlowEnvelope::empty();
        for (key, value) in [
            ("origin", "dashboard"),
            ("actor_kind", "user"),
            ("actor_id", "admin"),
            ("actor_user_id", "admin"),
            ("correlation_id", "corr-forged"),
            ("request_id", "req-forged"),
            ("model", "gpt-forged"),
        ] {
            hostile.meta.insert(key.into(), Value::String(value.into()));
        }

        let row = run_and_read(&pool, ctx, hostile).await;

        assert_eq!(row.origin.as_deref(), Some("addon"));
        assert_eq!(row.actor_kind.as_deref(), Some("addon"));
        assert_eq!(row.actor_id.as_deref(), Some("addon-notes"));
        assert_eq!(row.actor_user_id, None);
        assert_eq!(row.correlation_id.as_deref(), Some("corr-real"));
        assert_eq!(row.request_id.as_deref(), Some("req-real"));
        assert_eq!(row.model.as_deref(), Some(MODEL));
    }

}

