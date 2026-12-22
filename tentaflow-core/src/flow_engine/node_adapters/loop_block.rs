// ===== File: flow_engine/node_adapters/loop_block.rs - LoopNodeAdapter
// (node_type "loop", category logic). General-purpose iterator: runs a body
// flow repeatedly via the shared SubflowRunner - the output envelope of
// iteration N is the input of iteration N+1 - until the `until` CEL boolean
// turns true OR the iteration budget is exhausted. This is the harness loop
// (§3.4): the body flow ("Agent Iteration") owns one model→tools turn, and
// this block owns only the "repeat until done" mechanics, so the loop body
// stays fully editable in the Flow Builder. Iterations run in light mode (the
// runner skips the per-iteration flow_executions row so 25 iterations never
// spam the table) and the recursion guard (depth + visited set) is inherited
// from ExecutionContext exactly like `subflow`. After the
// loop the block stamps meta.loop_iterations + meta.loop_exit_reason. Harness
// control signals (harness_done / loop_max_iterations / loop_final_pass) stay
// in envelope.meta - engine plumbing exchanged with agent_context, never
// promoted to declared variables.
//
// Continuation nudges (§1.1): false-completion is common with open-weight
// models. After a body iteration signals `harness_done` (final, no tool calls)
// the loop applies two bounded heuristics BEFORE accepting the end:
//   * empty-after-tools (once per run): an empty final right after the model
//     used tools usually means it forgot to read the results - inject a
//     "process the tool results and continue" nudge and run one more iteration.
//   * intermediate-ack (≤2 per run): a short future-tense "I'll do X…" final
//     with no tools used is an acknowledgement, not an answer - inject a
//     "continue now, execute the tools" nudge and run one more iteration.
// Both are counted in envelope.meta and bounded; the synthetic nudge messages
// and counters are stripped from the envelope before the loop returns, so they
// never persist into the parent flow. (Harness §3.5 block 1, §3.5.0, §3.10,
// §3.11 C, §1.1.) =====

use std::time::Instant;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::BoxStream;
use serde_json::Value;

use crate::flow_engine::dispatchers::ProgressEvent;
use crate::flow_engine::envelope::{
    ChatMessage, ChatRole, EnvelopeDelta, FlowEnvelope, FlowValue, NodeInput,
};
use crate::flow_engine::expr::{evaluate_bool, ExprScope};
use crate::flow_engine::node_adapter::{
    ExecutionContext, NodeAdapter, PortSpec, StreamProducerAdapter,
};
use crate::flow_engine::subflow_runner::{SubflowRunner, SubflowRunnerSlot, MAX_SUBFLOW_DEPTH};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "loop";

/// Sentinel prefix on synthetic nudge messages so they can be stripped from the
/// envelope before the loop returns (they must NOT persist into the parent
/// flow). Visible to the model only during the run, exactly like a system note.
const NUDGE_PREFIX: &str = "[System:";

/// Body the empty-after-tools nudge injects (§1.1).
const NUDGE_EMPTY_AFTER_TOOLS: &str =
    "[System: the previous tool calls returned results but your reply was empty. \
Process the tool results and continue - do not stop yet.]";

/// Body the intermediate-ack nudge injects (§1.1).
const NUDGE_INTERMEDIATE_ACK: &str =
    "[System: continue now, execute the tools, only send the final answer after \
completing the work.]";

/// Meta key: whether the empty-after-tools nudge already fired (once per run).
const META_EMPTY_NUDGE_USED: &str = "loop_empty_nudge_used";
/// Meta key: how many intermediate-ack nudges fired (bounded to 2 per run).
const META_ACK_NUDGE_COUNT: &str = "loop_ack_nudge_count";
/// Cap on intermediate-ack nudges per run (§1.1).
const MAX_ACK_NUDGES: u64 = 2;
/// A final answer at or below this many chars counts as "short" for the
/// intermediate-ack heuristic (a real answer is rarely this terse).
const ACK_MAX_CHARS: usize = 240;

/// Default `until` expression (§3.5 block 1). The harness end-of-task signal
/// `harness_done` lives in `envelope.meta` (engine plumbing, set by tool_exec),
/// so the default reads it from the `meta` scope CEL exposes read-only - not
/// from `vars`. The `has(...)` guard is mandatory: CEL errors on a missing map
/// key, and `harness_done` is absent until tool_exec sets it, so a bare
/// `meta.harness_done == true` would fail every early iteration. A flow that
/// promotes the signal to a declared variable can override `until` to
/// `has(vars.harness_done) && vars.harness_done`.
const DEFAULT_UNTIL: &str = "has(meta.harness_done) && meta.harness_done == true";

/// Default iteration budget when neither node config nor
/// `meta.loop_max_iterations` (set by `agent_context` from the agent
/// definition) supplies one.
const DEFAULT_MAX_ITERATIONS: u32 = 25;

/// Hard cap on iterations regardless of config / meta override - bounds a
/// runaway agent loop. A configured or meta value above this is clamped down.
const MAX_ITERATIONS_CAP: u32 = 100;

pub struct LoopNodeAdapter {
    runner: SubflowRunnerSlot,
}

impl LoopNodeAdapter {
    pub fn new(runner: SubflowRunnerSlot) -> Self {
        Self { runner }
    }

    /// Resolves the body flow id from node config. Two mutually exclusive forms:
    ///   * `body_flow_id` - a static flow row id (authored loops, GUI builder).
    ///   * `body_flow_engine_id` - an addon engine-flow LOCAL id (e.g.
    ///     `retrieval_round`). The body flow gets a random UUID minted at
    ///     install, so an addon's outer flow cannot hardcode it; instead it
    ///     names the body by its local engine-flow id and the loop resolves
    ///     `{ctx.addon_id}:{id}` → published name → flow row id at runtime,
    ///     scoped to the running instance (RAG multi-hop E2.2).
    /// Exactly one form is required; both present is a misconfiguration.
    async fn resolve_body_flow_id(
        runner: &SubflowRunner,
        node: &FlowNode,
        ctx: &ExecutionContext,
    ) -> Result<String> {
        let static_id = node
            .config
            .get("body_flow_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let engine_id = node
            .config
            .get("body_flow_engine_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        match (static_id, engine_id) {
            (Some(_), Some(_)) => Err(anyhow!(
                "loop: config has both 'body_flow_id' and 'body_flow_engine_id' (pick one)"
            )),
            (Some(id), None) => Ok(id.to_string()),
            (None, Some(local)) => {
                let addon = ctx.addon_id.as_deref().ok_or_else(|| {
                    anyhow!(
                        "loop: 'body_flow_engine_id' wymaga wywołania flow JAKO MODEL przez \
                         addon (ctx.addon_id=None) - nie da się rozwiązać published-name"
                    )
                })?;
                let published = format!("{addon}:{local}");
                runner.resolve_published_flow_id(&published).await
            }
            (None, None) => Err(anyhow!(
                "loop: missing config 'body_flow_id' or 'body_flow_engine_id'"
            )),
        }
    }

    /// The `until` CEL boolean. Empty / absent config uses `DEFAULT_UNTIL`.
    fn until_expr(node: &FlowNode) -> String {
        node.config
            .get("until")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_UNTIL)
            .to_string()
    }

    /// Resolves the iteration budget: `meta.loop_max_iterations` (set by
    /// agent_context) overrides node config, which overrides the default;
    /// the result is always clamped to `MAX_ITERATIONS_CAP`.
    fn max_iterations(node: &FlowNode, envelope: &FlowEnvelope) -> u32 {
        let from_meta = envelope
            .meta
            .get("loop_max_iterations")
            .and_then(|v| v.as_i64())
            .filter(|n| *n > 0)
            .map(|n| n as u32);
        let from_config = node
            .config
            .get("max_iterations")
            .and_then(|v| v.as_i64())
            .filter(|n| *n > 0)
            .map(|n| n as u32);
        from_meta
            .or(from_config)
            .unwrap_or(DEFAULT_MAX_ITERATIONS)
            .min(MAX_ITERATIONS_CAP)
    }

    /// Whether a grace-summary final pass runs after the budget is exhausted
    /// (§1.1). Default false.
    fn final_pass_enabled(node: &FlowNode) -> bool {
        node.config
            .get("final_pass")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Evaluates `until` against the current envelope with `iteration` (the
    /// number of iterations already completed) bound as an extra. The harness
    /// signals it reads live in `meta`, exposed read-only by the CEL scope.
    fn until_true(expr: &str, envelope: &FlowEnvelope, iteration: u32) -> Result<bool> {
        let extras: [(&str, Value); 1] = [("iteration", Value::from(iteration))];
        let scope = ExprScope {
            vars: &envelope.variables,
            payload: &envelope.payload,
            artifacts: &envelope.artifacts,
            meta: &envelope.meta,
            extras: &extras,
        };
        evaluate_bool(expr, &scope, None).map_err(|e| anyhow!("loop until: {e}"))
    }

    /// The text of the last assistant message (the body's final turn this
    /// iteration), empty string when absent.
    fn last_assistant_text(envelope: &FlowEnvelope) -> String {
        envelope
            .context
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .map(|m| m.text_or_default())
            .unwrap_or_default()
    }

    /// True when the most recent turn used tools: the conversation tail ends in
    /// tool result messages (the body just ran `tool_exec`). Walks back from the
    /// end over any trailing assistant/tool messages looking for a `Tool` role
    /// before the next `User` boundary.
    fn used_tools_recently(envelope: &FlowEnvelope) -> bool {
        for m in envelope.context.messages.iter().rev() {
            match m.role {
                ChatRole::Tool => return true,
                ChatRole::User => return false,
                _ => {}
            }
        }
        false
    }

    /// Heuristic: a short, future-tense acknowledgement ("I'll do X…",
    /// "Let me…", "I will now…") rather than a real final answer (§1.1). Bounded
    /// to short texts so a genuine concise answer is not mistaken for an ack.
    fn looks_like_intermediate_ack(text: &str) -> bool {
        let t = text.trim();
        if t.is_empty() || t.chars().count() > ACK_MAX_CHARS {
            return false;
        }
        let lower = t.to_lowercase();
        const OPENERS: [&str; 8] = [
            "i'll ",
            "i will ",
            "let me ",
            "i'm going to ",
            "i am going to ",
            "i'll now ",
            "next, i'll ",
            "now i'll ",
        ];
        OPENERS.iter().any(|p| lower.starts_with(p))
    }

    /// Applies the §1.1 continuation heuristics to an iteration that just
    /// signalled `harness_done`. When a nudge fires it clears the done signal,
    /// appends a synthetic nudge message (stripped before the loop returns),
    /// bumps the bounded counter in meta, and returns true so the loop runs
    /// another iteration. Returns false to accept the completion as final.
    fn maybe_nudge(envelope: &mut FlowEnvelope) -> bool {
        // Only intervene on a real "final response" completion - never on an
        // `until` driven by some other condition.
        let final_response = envelope
            .meta
            .get("harness_exit_reason")
            .and_then(|v| v.as_str())
            == Some("final_response");
        if !final_response {
            return false;
        }

        let final_text = Self::last_assistant_text(envelope);

        // Empty-after-tools: fire at most once per run.
        let empty_used = envelope
            .meta
            .get(META_EMPTY_NUDGE_USED)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if final_text.trim().is_empty() && Self::used_tools_recently(envelope) && !empty_used {
            Self::inject_nudge(envelope, NUDGE_EMPTY_AFTER_TOOLS);
            envelope
                .meta
                .insert(META_EMPTY_NUDGE_USED.into(), Value::Bool(true));
            return true;
        }

        // Intermediate-ack: the body used NO tools this turn and the final reads
        // like an acknowledgement; bounded to MAX_ACK_NUDGES.
        let ack_count = envelope
            .meta
            .get(META_ACK_NUDGE_COUNT)
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if !Self::used_tools_recently(envelope)
            && Self::looks_like_intermediate_ack(&final_text)
            && ack_count < MAX_ACK_NUDGES
        {
            Self::inject_nudge(envelope, NUDGE_INTERMEDIATE_ACK);
            envelope
                .meta
                .insert(META_ACK_NUDGE_COUNT.into(), Value::from(ack_count + 1));
            return true;
        }

        false
    }

    /// Clears the done signal and appends a synthetic system nudge so the next
    /// body iteration sees it as the latest message. The message carries the
    /// `NUDGE_PREFIX` sentinel so `strip_scaffolding` can remove it later.
    fn inject_nudge(envelope: &mut FlowEnvelope, body: &str) {
        envelope.meta.remove("harness_done");
        envelope.meta.remove("harness_exit_reason");
        let mut msg = ChatMessage::system(body.to_string());
        // System role keeps it a trusted instruction channel; the sentinel
        // prefix is what marks it synthetic.
        msg.role = ChatRole::System;
        envelope.context.messages.push(msg);
    }

    /// Removes synthetic nudge messages and the nudge counters from the envelope
    /// so the loop's internal continuation scaffolding never persists into the
    /// parent flow (§1.1).
    fn strip_scaffolding(envelope: &mut FlowEnvelope) {
        envelope
            .context
            .messages
            .retain(|m| !m.text_or_default().starts_with(NUDGE_PREFIX));
        envelope.meta.remove(META_EMPTY_NUDGE_USED);
        envelope.meta.remove(META_ACK_NUDGE_COUNT);
    }

    /// Runs the guards (depth + cycle) shared by `execute` and `produce_stream`,
    /// resolves the runner, and returns the resolved loop plan + seed envelope.
    async fn prepare(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<(std::sync::Arc<SubflowRunner>, LoopPlan, FlowEnvelope)> {
        let runner = self
            .runner
            .read()
            .clone()
            .ok_or_else(|| anyhow!("loop: SubflowRunner slot not wired"))?;

        // Body flow id resolved here: static config id OR addon engine-flow
        // local id resolved to its install-stable published name. The runner is
        // resolved first so an unwired slot fails before any DB lookup.
        let body_flow_id = Self::resolve_body_flow_id(&runner, node, ctx).await?;

        // Same recursion guards as `subflow` (§3.10).
        if ctx.subflow_depth >= MAX_SUBFLOW_DEPTH {
            return Err(anyhow!(
                "loop: max nesting depth {MAX_SUBFLOW_DEPTH} reached (body flow '{body_flow_id}')"
            ));
        }
        if ctx.subflow_visited.iter().any(|v| v == &body_flow_id) {
            return Err(anyhow!(
                "loop: cycle detected - body flow '{body_flow_id}' already on the call path"
            ));
        }

        // The current envelope seeds iteration 0; each iteration's output feeds
        // the next. Built from the incoming input (falls back to the initial
        // envelope for a triggerless test harness).
        let seed: FlowEnvelope = inputs
            .first()
            .map(|i| (*i.envelope).clone())
            .unwrap_or_else(|| (*ctx.initial_envelope).clone());

        let plan = LoopPlan {
            body_flow_id,
            until: Self::until_expr(node),
            final_pass: Self::final_pass_enabled(node),
            // Budget is resolved against the seed envelope (agent_context has
            // already stamped meta.loop_max_iterations by the time the loop runs).
            max_iterations: Self::max_iterations(node, &seed),
        };
        Ok((runner, plan, seed))
    }

    /// Runs the budgeted blocking iterations: the body executes repeatedly (the
    /// output of iteration N is the input of N+1) until `until` turns true, the
    /// budget is exhausted, or cancel/deadline fires. Each iteration runs in
    /// light mode (no per-iteration flow_executions row) and drives the agent's
    /// tool-calling turn. Returns the final envelope, the iteration count, and
    /// the exit reason. Shared by `execute` (blocking) and `produce_stream`
    /// (streaming): the streaming path runs these intermediate tool-calling
    /// iterations blocking FIRST, then streams only the final iteration.
    async fn run_budgeted_iterations(
        runner: &SubflowRunner,
        plan: &LoopPlan,
        node: &FlowNode,
        ctx: &ExecutionContext,
        mut current: FlowEnvelope,
    ) -> Result<(FlowEnvelope, u32, &'static str)> {
        let mut iterations: u32 = 0;
        let exit_reason: &str = loop {
            // Cancel / deadline checked before each iteration - a long agent loop
            // must honour a client disconnect or the flow deadline without
            // waiting for the body to finish first.
            if ctx.cancel_token.is_cancelled() {
                break "cancelled";
            }
            // Iteration gating must honour the human-wait extension: a turn that
            // parked in `waiting_user` (ask_user / permission grant inside the
            // body's tool_exec) extends the SHARED deadline Arc, so the loop
            // driver reads `effective_deadline`, never the bare `deadline` -
            // otherwise the next iteration boundary would abort a run that the
            // §3.13 extension just kept alive.
            if ctx
                .effective_deadline()
                .is_some_and(|d| Instant::now() >= d)
            {
                break "cancelled";
            }
            // Exit-on-until is checked at the top so an already-satisfied
            // condition on entry runs zero body iterations.
            if Self::until_true(&plan.until, &current, iterations)? {
                break "until";
            }
            if iterations >= plan.max_iterations {
                break "max_iterations";
            }

            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::IterationStarted {
                    node_id: node.id.clone(),
                    n: iterations + 1,
                    max: plan.max_iterations,
                },
            );
            let next = runner
                .run(&plan.body_flow_id, current, ctx, 1, true)
                .await
                .map_err(|e| anyhow!("loop iteration {}: {e:#}", iterations + 1))?;
            current = next;
            iterations += 1;
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::IterationFinished {
                    node_id: node.id.clone(),
                    n: iterations,
                },
            );

            // Continuation nudges (§1.1): if the body declared the run done,
            // guard against a false completion. A fired nudge clears the done
            // signal and appends a synthetic instruction so the next iteration
            // continues; the bounded counters in meta stop it looping forever.
            if Self::until_true(&plan.until, &current, iterations)? {
                Self::maybe_nudge(&mut current);
            }
        };
        Ok((current, iterations, exit_reason))
    }
}

/// Resolved loop configuration, computed once in `prepare` and reused by the
/// blocking and streaming iteration drivers.
struct LoopPlan {
    body_flow_id: String,
    until: String,
    final_pass: bool,
    max_iterations: u32,
}

#[async_trait]
impl NodeAdapter for LoopNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        // `full` is the blocking loop result; `stream` (§3.11 B) forwards the
        // final iteration's stream and makes this block the parent's stream
        // producer (R7). This is the harness final-answer path.
        vec![
            PortSpec::new("full", FlowDataType::Any),
            PortSpec::new("stream", FlowDataType::Any),
        ]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        // The recursion guards, runner, resolved plan and seed envelope are
        // shared with `produce_stream` (§3.5 block 1, §3.10). Sequential
        // repetition of the same body is legal - the visited set tracks nesting
        // depth of distinct flows, not repeat count.
        let (runner, plan, seed) = self.prepare(node, inputs, ctx).await?;

        let (mut current, mut iterations, exit_reason) =
            Self::run_budgeted_iterations(&runner, &plan, node, ctx, seed).await?;

        // Strip the continuation-nudge scaffolding before the grace pass and the
        // return so it never persists into the parent flow (§1.1). Done before
        // the grace pass so that pass starts from the clean conversation too.
        Self::strip_scaffolding(&mut current);

        // Grace summary (§1.1): one extra body iteration with
        // meta.loop_final_pass=true so the body's llm block drops tools and asks
        // the model to summarise. Only after budget exhaustion (not on `until`
        // / `cancelled`), and not when cancel/deadline already fired.
        if plan.final_pass
            && exit_reason == "max_iterations"
            && !ctx.cancel_token.is_cancelled()
            && !ctx
                .effective_deadline()
                .is_some_and(|d| Instant::now() >= d)
        {
            current
                .meta
                .insert("loop_final_pass".into(), Value::Bool(true));
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::IterationStarted {
                    node_id: node.id.clone(),
                    n: iterations + 1,
                    max: plan.max_iterations,
                },
            );
            current = runner
                .run(&plan.body_flow_id, current, ctx, 1, true)
                .await
                .map_err(|e| anyhow!("loop final pass: {e:#}"))?;
            iterations += 1;
            // Clear the signal so it does not leak into the parent envelope.
            current.meta.remove("loop_final_pass");
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::IterationFinished {
                    node_id: node.id.clone(),
                    n: iterations,
                },
            );
            // A cancel/deadline that fired DURING the grace pass must still
            // surface - the loop chose "max_iterations" before the pass, so
            // re-check here and convert to the cancelled error path below.
            if ctx.cancel_token.is_cancelled()
                || ctx
                    .effective_deadline()
                    .is_some_and(|d| Instant::now() >= d)
            {
                return Err(anyhow!(
                    "loop '{}': cancelled during final pass after {iterations} iteration(s)",
                    node.id
                ));
            }
        }

        current
            .meta
            .insert("loop_iterations".into(), Value::from(iterations));
        current.meta.insert(
            "loop_exit_reason".into(),
            Value::String(exit_reason.to_string()),
        );
        // A cancelled / deadline-hit loop is a hard stop: surface it as a node
        // error so the executor aborts the flow rather than continuing with a
        // half-finished agent turn.
        if exit_reason == "cancelled" {
            // Keep payload non-Empty so downstream output has something to show.
            if matches!(current.payload, FlowValue::Empty) {
                current.payload = FlowValue::Text(String::new());
            }
            return Err(anyhow!(
                "loop '{}': cancelled after {iterations} iteration(s)",
                node.id
            ));
        }

        Ok(current)
    }
}

/// Wraps an already-computed envelope's text payload as a terminal one-shot
/// stream: one text delta carrying the final answer, then a finish delta. Used
/// by the streaming path when the loop already holds the final answer (the body
/// finished via `until`, or the budget ran out with no grace pass) so it does
/// NOT issue a redundant extra LLM call - that would double-bill and could
/// diverge from the answer the blocking iterations already produced.
fn terminal_stream_from(envelope: &FlowEnvelope) -> BoxStream<'static, Result<EnvelopeDelta>> {
    use crate::flow_engine::envelope::{FinishReason, LlmStreamChunk};
    use futures::StreamExt;
    let text = envelope.payload.as_text().unwrap_or_default().to_string();
    let deltas = vec![
        Ok(EnvelopeDelta::Llm(LlmStreamChunk {
            text_delta: text,
            ..Default::default()
        })),
        Ok(EnvelopeDelta::Llm(LlmStreamChunk {
            finish_reason: Some(FinishReason::Stop),
            ..Default::default()
        })),
    ];
    futures::stream::iter(deltas).boxed()
}

/// §3.11 B - the harness stream path. When a flow wires this block's `stream`
/// output port, the loop is the parent's stream producer.
///
/// Control flow (SCOPE item 5 - `max_iterations` + cancel/deadline are still
/// honoured; this mirrors `execute` exactly so the streamed answer never differs
/// from the blocking one):
///   1. The intermediate tool-calling iterations run BLOCKING via
///      `run_budgeted_iterations` - exactly as `execute` would - until `until`
///      turns true, the budget is exhausted, or cancel/deadline fires. These
///      drive the agent's tool calls and MUST complete before any streaming.
///   2a. `until`: the body's `tool_exec` already produced the final no-tool
///      answer (it is in `current.payload`). It is forwarded as a terminal
///      stream - NO extra LLM call. Issuing a fresh streaming pass here would
///      re-answer a turn that already finished, doubling the model cost and
///      risking a streamed summary that diverges from the computed answer.
///   2b. `max_iterations` WITH `final_pass`: one FINAL body iteration runs
///      STREAMING with `meta.loop_final_pass=true`, so the body's `llm` block
///      drops tools (deterministic - `pick_tools` returns empty on the final
///      pass) and produces the streaming grace summary (§1.1). This is the only
///      case that streams a fresh pass, matching `execute`'s grace-summary gate.
///   2c. `max_iterations` WITHOUT `final_pass`: the budget ran out; the last
///      computed envelope is the answer, forwarded as a terminal stream.
/// A loop that exited blocking for `cancelled` does NOT run a streaming final
/// pass - the cancel surfaces as a producer error so the executor aborts.
#[async_trait]
impl StreamProducerAdapter for LoopNodeAdapter {
    async fn produce_stream(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        let (runner, plan, seed) = self.prepare(node, inputs, ctx).await?;

        // Step 1: run intermediate tool-calling iterations blocking.
        let (mut current, iterations, exit_reason) =
            Self::run_budgeted_iterations(&runner, &plan, node, ctx, seed).await?;

        // Strip nudge scaffolding before forwarding / the grace stream pass so it
        // never reaches the client or the parent flow (§1.1).
        Self::strip_scaffolding(&mut current);

        if exit_reason == "cancelled" {
            return Err(anyhow!(
                "loop '{}': cancelled after {iterations} iteration(s)",
                node.id
            ));
        }

        // The grace-summary streaming pass runs ONLY when the budget was
        // exhausted AND final_pass is configured - identical gate to `execute`.
        // Every other terminal state already holds the final answer.
        if exit_reason != "max_iterations" || !plan.final_pass {
            return Ok(terminal_stream_from(&current));
        }

        // Grace summary: drop tools via loop_final_pass so the model produces a
        // clean streaming answer instead of another tool call, then forward the
        // body's stream.
        current
            .meta
            .insert("loop_final_pass".into(), Value::Bool(true));
        ctx.progress.emit(
            &ctx.progress_scope,
            ProgressEvent::IterationStarted {
                node_id: node.id.clone(),
                n: iterations + 1,
                max: plan.max_iterations,
            },
        );
        let exec = runner
            .run_streaming(&plan.body_flow_id, current, ctx, 1, true)
            .await
            .map_err(|e| anyhow!("loop final stream pass: {e:#}"))?;
        Ok(exec.stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrations, DbPool};
    use crate::flow_engine::dispatcher::build_registry_for_test;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::node_adapter::AdapterRegistry;
    use crate::flow_engine::subflow_runner::SubflowRunner;
    use serde_json::json;
    use std::sync::Arc;

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("memory db");
        migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn insert_flow(pool: &DbPool, id: &str, name: &str, flow_json: &str, status: &str) {
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO flows (id, name, service_type, flow_json, status, is_default) \
             VALUES (?1, ?2, NULL, ?3, ?4, 0)",
            rusqlite::params![id, name, flow_json, status],
        )
        .expect("insert flow");
    }

    /// Counter body flow: a `loop_test_body` node increments meta.iter and sets
    /// meta.harness_done=true once meta.iter reaches `stop_at`. Registered into
    /// a custom registry so the SubflowRunner can compile a flow referencing it.
    fn counter_registry_and_runner(
        pool: DbPool,
        stop_at: i64,
    ) -> (Arc<AdapterRegistry>, SubflowRunnerSlot) {
        let mut registry = build_registry_for_test();
        registry.register(Arc::new(CounterBodyAdapter { stop_at }));
        let registry = Arc::new(registry);
        let slot: SubflowRunnerSlot = Arc::new(parking_lot::RwLock::new(None));
        let runner = Arc::new(SubflowRunner::new(pool, Arc::downgrade(&registry)));
        *slot.write() = Some(runner);
        (registry, slot)
    }

    struct CounterBodyAdapter {
        stop_at: i64,
    }

    #[async_trait]
    impl NodeAdapter for CounterBodyAdapter {
        fn node_type(&self) -> &str {
            "loop_test_body"
        }
        fn input_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("text", FlowDataType::Text)]
        }
        fn output_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new("text", FlowDataType::Text)]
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
            env.meta.insert("iter".into(), Value::from(n));
            if n >= self.stop_at {
                env.meta.insert("harness_done".into(), Value::Bool(true));
            }
            // Text payload so the `text` output port stays type-valid.
            env.payload = FlowValue::Text(format!("iter {n}"));
            Ok(env)
        }
    }

    /// Body flow JSON: trigger → loop_test_body → output. The counter node sees
    /// the trigger envelope (carrying meta from the parent loop), bumps it, and
    /// output echoes it back as the iteration result.
    fn counter_body_json() -> String {
        json!({
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "b", "type": "loop_test_body", "config": {}},
                {"id": "o", "type": "output", "config": {"format": "text"}}
            ],
            "edges": [
                {"from": "t", "from_port": "text", "to": "b", "to_port": "text"},
                {"from": "b", "from_port": "text", "to": "o", "to_port": "text"}
            ]
        })
        .to_string()
    }

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "loop1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(env: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "trigger".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    #[tokio::test]
    async fn loop_respects_max_iterations_cap() {
        let pool = db();
        let body_id = "22222222-loop-0000-0000-000000000001";
        insert_flow(
            &pool,
            body_id,
            "counter-body",
            &counter_body_json(),
            "active",
        );
        // Body never sets harness_done (stop_at far above the budget), so the
        // loop must stop at max_iterations.
        let (_registry, slot) = counter_registry_and_runner(pool.clone(), 1000);

        let out = LoopNodeAdapter::new(slot)
            .execute(
                &node(json!({"body_flow_id": body_id, "max_iterations": 5})),
                &[input(FlowEnvelope::empty())],
                &stub_ctx(),
            )
            .await
            .expect("execute");

        assert_eq!(
            out.meta.get("loop_exit_reason").and_then(|v| v.as_str()),
            Some("max_iterations")
        );
        assert_eq!(
            out.meta.get("loop_iterations").and_then(|v| v.as_i64()),
            Some(5)
        );
    }

    // --- §1.1 continuation nudges -------------------------------------------
}
