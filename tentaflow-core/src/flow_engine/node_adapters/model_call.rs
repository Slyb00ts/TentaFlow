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
    let call_deadline = Instant::now() + call.timeout;
    req.deadline = Some(ctx.deadline.map_or(call_deadline, |d| d.min(call_deadline)));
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
    match tokio::time::timeout(call.timeout, ctx.llm.execute_chat(req)).await {
        Ok(result) => result,
        Err(_) => Err(anyhow!(
            "{}: model call exceeded {} s",
            node.node_type,
            call.timeout.as_secs()
        )),
    }
}
