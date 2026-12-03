// ===== File: flow_engine/node_adapters/model_call.rs - a block's own model calls, each one a step on the Events log =====
//
// A block that calls a model many times by itself (one call per document
// fragment) spends nearly all of its time in those calls. Each call is
// reported as a step of its own - started, finished, with what it sent and
// what came back - under an id no other call of the run shares, so a long
// ingest is visible while it runs instead of being one opaque block.
//
// Every call carries its own deadline: such a block has no total budget that
// would catch a model that stopped answering (`executor::bounds_each_model_call`).

use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};

use crate::flow_engine::dispatchers::llm::{LlmRequest, LlmResponse};
use crate::flow_engine::dispatchers::ProgressEvent;
use crate::flow_engine::envelope::{ChatMessage, FlowEnvelope};
use crate::flow_engine::node_adapter::ExecutionContext;
use crate::flow_engine::types::FlowNode;
use crate::inference::call_turn::{self, CallTurn};

/// What one chat call of a block sends besides its messages.
#[derive(Debug, Clone)]
pub(crate) struct ChatCall {
    pub model: String,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub reasoning_effort: Option<String>,
    /// Longest this one call may take; the run's own deadline still wins when
    /// it is earlier.
    pub timeout: Duration,
}

/// Whether the run itself is over: cancelled, or past its own deadline. A
/// model call that failed then failed because of the run, not because of what
/// it was asked, so a block must not carry on with its next call.
pub(crate) fn run_stopped(ctx: &ExecutionContext) -> bool {
    ctx.cancel_token.is_cancelled()
        || ctx
            .effective_deadline()
            .is_some_and(|deadline| Instant::now() >= deadline)
}

/// Reports `work` as the step `step_id` of `node` on the Events log. `input`
/// is recorded only when the log keeps step I/O; `output` turns the result
/// into what the log shows.
pub(crate) async fn step<T, F>(
    node: &FlowNode,
    ctx: &ExecutionContext,
    step_id: String,
    what: &str,
    input: impl FnOnce() -> String,
    output: impl FnOnce(&T) -> String,
    work: F,
) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    ctx.progress.emit(
        &ctx.progress_scope,
        ProgressEvent::NodeStarted {
            node_id: step_id.clone(),
            node_type: format!("{}.{what}", node.node_type),
        },
    );
    let input = ctx.progress.wants_io().then(input);
    let result = work.await;
    if let Some(input) = input {
        ctx.progress.emit(
            &ctx.progress_scope,
            ProgressEvent::NodeIo {
                node_id: step_id.clone(),
                input: Some(crate::events::step_io::limit_side(input)),
                output: result
                    .as_ref()
                    .ok()
                    .map(|value| crate::events::step_io::limit_side(output(value))),
            },
        );
    }
    ctx.progress.emit(
        &ctx.progress_scope,
        ProgressEvent::NodeFinished {
            node_id: step_id,
            status: if result.is_ok() { "ok" } else { "error" }.to_string(),
        },
    );
    result
}

/// One chat completion of `node`, logged as the step `step_id`.
pub(crate) async fn chat(
    node: &FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
    step_id: String,
    what: &str,
    call: &ChatCall,
    messages: Vec<ChatMessage>,
) -> Result<LlmResponse> {
    // Taken before the messages move into the request; skipped when the log
    // keeps no step I/O, so a long prompt is not copied for nothing.
    let input = ctx
        .progress
        .wants_io()
        .then(|| serde_json::json!({ "model": call.model, "messages": messages }).to_string());
    step(
        node,
        ctx,
        step_id,
        what,
        move || input.unwrap_or_default(),
        |response: &LlmResponse| {
            // Recorded as the assistant turn, like an `llm` step: a reasoning
            // model's thinking is part of what the call produced.
            let mut turn = ChatMessage::assistant(response.content.clone());
            turn.reasoning_content = response.reasoning_content.clone();
            serde_json::to_string_pretty(&turn).unwrap_or_default()
        },
        send(node, envelope, ctx, call, messages),
    )
    .await
}

async fn send(
    node: &FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
    call: &ChatCall,
    messages: Vec<ChatMessage>,
) -> Result<LlmResponse> {
    let mut req = LlmRequest::new(call.model.clone(), ctx.provenance());
    req.messages = messages;
    req.temperature = call.temperature;
    req.max_tokens = call.max_tokens;
    req.reasoning_effort = call.reasoning_effort.clone();
    req.deadline = Some(call_deadline(ctx, call.timeout));
    req.cancel_token = ctx.cancel_token.clone();
    req.user_id = ctx.user_id.clone();
    req.user_role = ctx.user_role.clone();
    req.flow_node_id = Some(node.id.clone());
    req.flow_id = envelope
        .meta
        .get("flow_id")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    req.correlation_id = ctx.correlation_id.clone();
    // The dispatcher honours the deadline on the way to a backend; the timer
    // here also bounds a backend that accepted the request and went silent.
    let turn = CallTurn::new();
    let result = tokio::time::timeout(
        call.timeout,
        call_turn::scope(turn.clone(), ctx.llm.execute_chat(req)),
    )
    .await;
    result.unwrap_or_else(|_| Err(call_timeout_error(&node.node_type, call.timeout, &turn)))
}

/// Deadline of one call: its own timeout, or the run's deadline (including
/// the time it spent waiting for a person) when that comes first - the same
/// deadline [`run_stopped`] reads.
fn call_deadline(ctx: &ExecutionContext, timeout: Duration) -> Instant {
    let own = Instant::now() + timeout;
    ctx.effective_deadline().map_or(own, |run| run.min(own))
}

/// The error of a call whose timer fired. A call its engine never started
/// (it waited behind another generation the whole time) says nothing about
/// what it was asked: it is a busy backend, waited for like any other. One
/// that ran out of time while computing is the call's own timeout.
pub(crate) fn call_timeout_error(what: &str, timeout: Duration, turn: &CallTurn) -> anyhow::Error {
    if turn.still_queued() {
        anyhow!(
            "{}: {what}: the model call waited {} s for its engine and never started",
            crate::error::BACKEND_BUSY_CODE,
            timeout.as_secs()
        )
    } else {
        anyhow!(
            "{}: {what}: model call exceeded {} s",
            crate::error::MODEL_CALL_TIMEOUT_CODE,
            timeout.as_secs()
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use anyhow::Result;
    use async_trait::async_trait;
    use futures::stream::BoxStream;

    use super::{send, ChatCall};
    use crate::flow_engine::dispatchers::llm::{LlmDispatcher, LlmRequest, LlmResponse};
    use crate::flow_engine::envelope::{FlowEnvelope, LlmStreamChunk};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::types::FlowNode;
    use crate::inference::call_turn;

    /// What the engine behind the dispatcher does with a call.
    enum Engine {
        /// Records the deadline the call carries and refuses it.
        RecordDeadline(Arc<parking_lot::Mutex<Option<Instant>>>),
        /// Waits in its queue and never takes the call.
        StaysQueued,
        /// Takes the call and never answers.
        StartsAndHangs,
    }

    #[async_trait]
    impl LlmDispatcher for Engine {
        async fn execute_chat(&self, req: LlmRequest) -> Result<LlmResponse> {
            match self {
                Engine::RecordDeadline(seen) => {
                    *seen.lock() = req.deadline;
                    anyhow::bail!("recorded")
                }
                Engine::StaysQueued => {
                    call_turn::current().expect("the block opens a turn").mark_queued();
                    std::future::pending().await
                }
                Engine::StartsAndHangs => {
                    let turn = call_turn::current().expect("the block opens a turn");
                    turn.mark_queued();
                    turn.mark_started();
                    std::future::pending().await
                }
            }
        }
        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            unreachable!("the block streams nothing")
        }
    }

    fn node() -> FlowNode {
        serde_json::from_value(serde_json::json!({"id": "openie", "type": "tentagraf_openie"}))
            .expect("node")
    }

    fn call(timeout: Duration) -> ChatCall {
        ChatCall {
            model: "rag-llm".into(),
            temperature: None,
            max_tokens: None,
            reasoning_effort: None,
            timeout,
        }
    }

    /// The run's deadline grows by the time it waited for a person; a call
    /// must carry that deadline, the one `run_stopped` reads, not the bare
    /// starting one (which would cut the call short after an `ask_user`).
    #[tokio::test]
    async fn a_call_carries_the_run_deadline_extended_by_human_waits() {
        let seen = Arc::new(parking_lot::Mutex::new(None));
        let mut ctx = stub_ctx();
        ctx.llm = Arc::new(Engine::RecordDeadline(seen.clone()));
        let base = Instant::now() + Duration::from_secs(10);
        ctx.deadline = Some(base);
        ctx.deadline_extension_ms.store(60_000, Ordering::Relaxed);

        let _ = send(&node(), &FlowEnvelope::empty(), &ctx, &call(Duration::from_secs(600)), vec![]).await;
        let deadline = seen.lock().expect("the call carries a deadline");
        assert_eq!(deadline, base + Duration::from_secs(60));

        // The call's own timeout still wins when it comes first.
        let _ = send(&node(), &FlowEnvelope::empty(), &ctx, &call(Duration::from_secs(1)), vec![]).await;
        let deadline = seen.lock().expect("the call carries a deadline");
        assert!(deadline < base, "the per-call timeout is the earlier deadline");
    }

    /// A call that waited behind another generation for its whole time was
    /// never computed: a busy backend, which the ingest waits for. One that
    /// started and ran out of time is the call's own timeout.
    #[tokio::test]
    async fn a_timeout_in_the_engine_queue_is_a_busy_backend_not_the_calls_own() {
        let mut ctx = stub_ctx();
        ctx.llm = Arc::new(Engine::StaysQueued);
        let queued = send(&node(), &FlowEnvelope::empty(), &ctx, &call(Duration::from_millis(30)), vec![])
            .await
            .expect_err("the call never answers");
        let text = format!("{queued:#}");
        assert!(crate::error::is_backend_unavailable_text(&text), "{text}");
        assert!(!crate::error::is_request_scoped_failure_text(&text), "{text}");

        ctx.llm = Arc::new(Engine::StartsAndHangs);
        let started = send(&node(), &FlowEnvelope::empty(), &ctx, &call(Duration::from_millis(30)), vec![])
            .await
            .expect_err("the call never answers");
        let text = format!("{started:#}");
        assert!(crate::error::is_request_scoped_failure_text(&text), "{text}");
        assert!(!crate::error::is_backend_unavailable_text(&text), "{text}");
    }
}
