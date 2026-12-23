// ============ File: jobs.rs - fenced process service jobs using the existing flow executor ============

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use tentaflow_protocol::processes::{
    ActivityOutcome, ActivityResult, ActivityVerification, ProcessNodeKind, ServiceImplementation,
    ServiceImplementationKind,
};
use tokio_util::sync::CancellationToken;

use super::repository::{
    self, ActivityResultOrigin, ClaimedProcessJob, ExpressionObservation, ObservedActivityResult,
    PinnedServiceRole,
};
use super::runtime::{plan_job_result, validate_output};
use super::blocks::BlockAccessError;
use super::external_step;
use super::tool_host::{check_tool_arguments, tool_arguments, ToolAccessError};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::{DispatchError, FlowDispatcher, PinnedFlowSnapshot};
use crate::flow_engine::envelope::{FlowEnvelope, FlowExecutionOutcome, FlowValue};
use crate::flow_engine::expr::{flow_value_to_json, InfrastructureExprError};
use crate::flow_engine::node_adapters::external_service;

pub const LEASE_RENEWAL: Duration = Duration::from_secs(10);

#[cfg(test)]
pub(super) fn failure_for_test(code: &str, message: String) -> ActivityResult {
    failure(code, message)
}

pub(super) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn failure(code: &str, message: impl Into<String>) -> ActivityResult {
    let message = message.into();
    let summary = repository::bounded_failure_message(&message);
    if summary != message {
        // The text may come from an addon or flow; only its size is logged.
        tracing::error!(code, message_len = message.len(), "full process service failure exceeds its history summary budget");
    }
    ActivityResult {
        outcome: ActivityOutcome::Error,
        code: Some(code.into()),
        summary,
        outputs: Value::Null,
        evidence: Vec::new(),
    }
}

fn normalize_outcome(outcome: FlowExecutionOutcome) -> Result<ActivityResult> {
    if let Some(error) = outcome.error {
        return Ok(failure("FLOW_ERROR", error));
    }
    let envelope = outcome.final_envelope;
    let variables = envelope
        .variables
        .iter()
        .map(|(key, value)| (key.clone(), flow_value_to_json(value)))
        .collect::<BTreeMap<_, _>>();
    let artifacts = envelope
        .artifacts
        .iter()
        .map(|(key, value)| (key.clone(), flow_value_to_json(value)))
        .collect::<BTreeMap<_, _>>();
    let outputs = json!({
        "payload": flow_value_to_json(&envelope.payload),
        "variables": variables,
        "artifacts": artifacts,
    });
    validate_output(&outputs)?;
    Ok(ActivityResult {
        outcome: ActivityOutcome::Completed,
        code: None,
        summary: "The pinned flow returned an activity result".into(),
        outputs,
        evidence: vec![format!(
            "flow_execution_latency_ms:{}",
            outcome.total_latency_ms
        )],
    })
}

pub(super) fn observed_result(
    outcome: FlowExecutionOutcome,
    expression: Option<&str>,
    variables: &Value,
    extra: &[(String, Value)],
) -> ObservedActivityResult {
    let platform_error = outcome.error.is_some();
    match normalize_outcome(outcome) {
        Err(error) => output_limit_result(error),
        Ok(result) => classify_result(result, platform_error, expression, variables, extra),
    }
}

pub(super) fn output_limit_result(error: anyhow::Error) -> ObservedActivityResult {
    ObservedActivityResult {
        result: failure("OUTPUT_LIMIT", error.to_string()),
        origin: ActivityResultOrigin::Platform,
        expression_observation: None,
        verification: None,
    }
}

/// The result of an addon tool call. A returned value is the activity output
/// under `result`. A failed call is a platform-origin `TOOL_ERROR` result: like
/// every platform error it skips `result_expression` and cannot be caught by an
/// error or escalation boundary event, so it ends in an incident. Only a
/// successful output can become a business (`Contract`) result, and only
/// through a `result_expression`.
fn observed_tool_result(
    outcome: std::result::Result<Value, String>,
    tool_ref: &str,
    expression: Option<&str>,
    variables: &Value,
    extra: &[(String, Value)],
) -> ObservedActivityResult {
    match outcome {
        Err(message) => classify_result(failure("TOOL_ERROR", message), true, expression, variables, extra),
        Ok(value) => {
            let outputs = json!({ "result": value });
            if let Err(error) = validate_output(&outputs) {
                return output_limit_result(error);
            }
            let result = ActivityResult {
                outcome: ActivityOutcome::Completed,
                code: None,
                summary: "The addon tool returned a result".into(),
                outputs,
                evidence: vec![format!("addon_tool:{tool_ref}")],
            };
            classify_result(result, false, expression, variables, extra)
        }
    }
}

/// Decides the origin of a normalized result: anything the platform produced
/// is `Platform`, an unexpressed success is `Envelope`, and only a
/// `result_expression` can yield a `Contract` result.
pub(super) fn classify_result(
    result: ActivityResult,
    platform_error: bool,
    expression: Option<&str>,
    variables: &Value,
    extra: &[(String, Value)],
) -> ObservedActivityResult {
    if platform_error {
        return ObservedActivityResult {
            result,
            origin: ActivityResultOrigin::Platform,
            expression_observation: None,
            verification: None,
        };
    }
    let Some(expression) = expression else {
        return ObservedActivityResult {
            result,
            origin: ActivityResultOrigin::Envelope,
            expression_observation: None,
            verification: None,
        };
    };
    let expression_observation = ExpressionObservation {
        normalized_outputs: result.outputs.clone(),
        evaluation_variables: variables.clone(),
    };
    match super::runtime::evaluate(expression, variables, &result.outputs, extra)
        .and_then(parse_contract_result)
    {
        Ok(result) => ObservedActivityResult {
            result,
            origin: ActivityResultOrigin::Contract,
            expression_observation: Some(expression_observation),
            verification: None,
        },
        Err(error) => ObservedActivityResult {
            result: failure("RESULT_EXPRESSION_ERROR", format!("{error:#}")),
            origin: ActivityResultOrigin::Platform,
            expression_observation: None,
            verification: None,
        },
    }
}

/// The work result of a step with a test or critic, unless it reads like a
/// verdict (a code or evidence only a verifier writes): then it is the failed
/// result expression it effectively is. Any other step may say what it likes.
pub(super) fn refuse_verdict_imitation(
    verification: &ActivityVerification,
    work: ObservedActivityResult,
) -> ObservedActivityResult {
    if verification.automatic().is_none() || work.origin != ActivityResultOrigin::Contract {
        return work;
    }
    match super::verification::reject_verdict_imitation(&work.result) {
        Ok(()) => work,
        Err(error) => ObservedActivityResult {
            result: failure("RESULT_EXPRESSION_ERROR", format!("{error:#}")),
            origin: ActivityResultOrigin::Platform,
            expression_observation: None,
            verification: None,
        },
    }
}

pub(crate) fn parse_contract_result(value: Value) -> Result<ActivityResult> {
    let object = value
        .as_object()
        .context("service result expression must return a complete ActivityResult object")?;
    ensure!(
        object.len() == 5
            && ["outcome", "code", "summary", "outputs", "evidence"]
                .iter()
                .all(|key| object.contains_key(*key)),
        "service result expression must return exactly outcome/code/summary/outputs/evidence"
    );
    let result: ActivityResult = serde_json::from_value(value)?;
    validate_output(&result.outputs)?;
    ensure!(
        result.summary.len() <= 32 * 1024
            && result.evidence.len() <= 64
            && result.evidence.iter().all(|s| s.len() <= 2048),
        "service business result metadata exceeds its budget"
    );
    if let Some(code) = &result.code {
        ensure!(
            !code.is_empty()
                && code.len() <= 64
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b)),
            "service business error code is invalid"
        );
    }
    ensure!(
        serde_json::to_vec(&result)?.len() <= 384 * 1024 - 4096,
        "service business result exceeds history/detail budget"
    );
    Ok(result)
}

pub(super) fn fail_claim(
    pool: &DbPool,
    worker_id: &str,
    claimed: &ClaimedProcessJob,
    code: &str,
    error: impl std::fmt::Display,
    observed: Option<&ObservedActivityResult>,
) -> Result<()> {
    let message = error.to_string();
    // The text can carry flow, addon or user content; only its size is logged.
    tracing::error!(job_id = %claimed.job.job_id, code, message_len = message.len(), "process service claim failed");
    // A revocation found by the caller must hold even where the database cannot
    // see it (an addon tool permission), so an observed result is blocked.
    repository::fail_job_with_authority(
        pool,
        &claimed.job.job_id,
        claimed.job.attempt,
        claimed.job.fence,
        worker_id,
        code,
        &message,
        now_ms(),
        observed,
        code == "SOURCE_ACCESS_REVOKED",
    )?;
    Ok(())
}

/// An acceptance failed for a reason planning again cannot change: a revoked actor or
/// source is an access failure, anything else is a failed acceptance. Either way the
/// observed result stays recorded and the failure shows as an incident.
fn fail_acceptance(
    pool: &DbPool,
    worker_id: &str,
    claimed: &ClaimedProcessJob,
    result: &ObservedActivityResult,
    error: anyhow::Error,
) -> Result<()> {
    let code = if repository::is_authority_denied(&error) {
        "SOURCE_ACCESS_REVOKED"
    } else {
        "RESULT_ACCEPTANCE_FAILED"
    };
    fail_claim(pool, worker_id, claimed, code, error, Some(result))
}

fn script_infrastructure(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<InfrastructureExprError>())
}

/// Everything the shared claim/dispatch/observation machinery needs, whatever
/// the Service task runs.
pub(super) struct ServiceJob<'a> {
    pub(super) pool: &'a DbPool,
    pub(super) dispatcher: &'a Arc<FlowDispatcher>,
    pub(super) worker_id: &'a str,
    pub(super) claimed: &'a ClaimedProcessJob,
    pub(super) cancel: &'a CancellationToken,
    pub(super) timeout: Duration,
    pub(super) result_expression: Option<&'a str>,
    pub(super) verification: &'a ActivityVerification,
    /// What the step runs; a critic is given no more tools than an agent step allows.
    pub(super) implementation: &'a ServiceImplementation,
    pub(super) effective: &'a Value,
    pub(super) repeat_extra: &'a [(String, Value)],
}

/// The answer of a source access re-check.
pub(super) enum AccessCheck {
    Allowed,
    /// Access is definitely gone (permission or initiator lost, flow denied).
    /// The message is only ever stored with the failure.
    Revoked(String),
    /// Cannot tell right now (the addon is stopped or restarting). Not a
    /// revocation: a result already in hand stays recorded and is applied later.
    Undecided,
}

/// Re-checks, before and during execution, that the initiator may still use
/// the task's source.
pub(super) type Authorize<'a> = &'a (dyn Fn() -> AccessCheck + Send + Sync);

fn tool_access(result: std::result::Result<super::tool_host::ProcessToolDescriptor, ToolAccessError>) -> AccessCheck {
    match result {
        Ok(_) => AccessCheck::Allowed,
        Err(error @ (ToolAccessError::PermissionDenied | ToolAccessError::Initiator)) => {
            AccessCheck::Revoked(error.to_string())
        }
        Err(ToolAccessError::Unavailable
            | ToolAccessError::OtherOrganization
            | ToolAccessError::Missing) => AccessCheck::Undecided,
    }
}

/// How an executor's work ended, before the shared machinery decides what the
/// job does with it.
pub(super) enum ExecutionEnd {
    /// The source produced a result. `recheck` asks for the initiator's access
    /// to be confirmed first, for results that may be a symptom of a revocation.
    Observed {
        result: Box<ObservedActivityResult>,
        recheck: bool,
    },
    /// No result: the job fails with `code` unless access was revoked.
    Failed { code: &'static str, message: String },
    /// The source refused the initiator.
    Revoked(String),
    /// An external service gives the result later; the job stays as it is.
    Waits,
}

pub(super) fn observed_result_end(result: ObservedActivityResult) -> ExecutionEnd {
    ExecutionEnd::Observed { result: Box::new(result), recheck: false }
}

pub async fn execute_claimed(
    pool: &DbPool,
    dispatcher: &Arc<FlowDispatcher>,
    worker_id: &str,
    claimed: ClaimedProcessJob,
    cancel: CancellationToken,
) -> Result<()> {
    let node = repository::scope_node(
        &claimed.snapshot.model,
        &claimed.snapshot.instance.process_id,
        &claimed.snapshot.scopes,
        &claimed.job.instance_id,
        &claimed.job.scope_id,
        &claimed.job.node_id,
    )?;
    let effective = repository::effective_scope_variables(
        &claimed.snapshot.scopes,
        &claimed.snapshot.scope_variables,
        &claimed.job.instance_id,
        &claimed.snapshot.instance.variables,
        &claimed.job.scope_id,
    )?;
    let repeated = claimed.snapshot.repetition_occurrences.iter()
        .find(|row| row.job_id.as_deref() == Some(claimed.job.job_id.as_str()));
    let (effective, repeat_extra) = if let Some(occurrence) = repeated {
        let group = claimed.snapshot.repetition_groups.iter()
            .find(|row| row.group_id == occurrence.group_id)
            .context("repeated Service has no durable group")?;
        let variables = if group.mode == tentaflow_protocol::processes::ProcessRepetitionGroupMode::StructuredLoop {
            occurrence.input_variables.clone()
        } else {
            group.entry_variables.clone()
        };
        (variables, vec![("repeat".to_owned(), json!({
            "group_id":group.group_id,"index":occurrence.ordinal,"item":occurrence.item
        }))])
    } else {
        (effective, Vec::new())
    };
    let ProcessNodeKind::ServiceTask {
        flow_id,
        input_mapping,
        timeout_seconds,
        result_expression,
        implementation,
        verification,
        ..
    } = &node.kind
    else {
        return fail_claim(
            pool,
            worker_id,
            &claimed,
            "INVALID_SERVICE_JOB",
            "job node is not a service task",
            None,
        );
    };
    if let ServiceImplementation::Unbound { origin } = implementation {
        return refuse_unbound(pool, worker_id, &claimed, &node.id, origin);
    }
    let source_ref = implementation.source_ref(flow_id);
    let snapshot = claimed
        .snapshot
        .service_snapshots
        .iter()
        .find(|snapshot| {
            snapshot.info.node_id == node.id
                && snapshot.role == PinnedServiceRole::Implementation
                && snapshot.implementation_kind == implementation.kind()
                && snapshot.info.flow_id == source_ref
        })
        .context("pinned service graph missing")?;
    let job = ServiceJob {
        pool,
        dispatcher,
        worker_id,
        claimed: &claimed,
        cancel: &cancel,
        timeout: Duration::from_secs(u64::from(*timeout_seconds)),
        result_expression: result_expression.as_deref(),
        verification,
        implementation,
        effective: &effective,
        repeat_extra: &repeat_extra,
    };
    // The work of a step whose service has answered is done; what its verifier
    // can do is asked after it, and must not put the step off.
    if !external_step::is_answered(&job)? && !super::verification::verifier_ready(&job)? {
        return Ok(());
    }
    match implementation {
        ServiceImplementation::Flow => execute_flow(&job, snapshot, flow_id).await,
        ServiceImplementation::AddonTool { addon_id, tool_name } => {
            execute_tool(&job, snapshot, addon_id, tool_name, input_mapping).await
        }
        ServiceImplementation::Block { node_type, config } => {
            execute_block(&job, snapshot, node_type, config).await
        }
        ServiceImplementation::Unbound { origin } => {
            refuse_unbound(pool, worker_id, &claimed, &node.id, origin)
        }
        ServiceImplementation::Agent {
            agent_id,
            goal_expression,
            allowed_tools,
            output_schema,
            ..
        } => {
            super::agent_exec::execute_agent(
                &job,
                snapshot,
                super::agent_exec::AgentStep {
                    agent_id,
                    goal_expression,
                    allowed_tools,
                    output_schema: output_schema.as_ref(),
                },
            )
            .await
        }
    }
}

/// An unbound step has no pin, so it is refused before the pin lookup; the
/// match arm repeats the refusal rather than assume that ordering.
fn refuse_unbound(
    pool: &DbPool,
    worker_id: &str,
    claimed: &ClaimedProcessJob,
    node_id: &str,
    origin: &str,
) -> Result<()> {
    fail_claim(
        pool,
        worker_id,
        claimed,
        super::model::UNBOUND_IMPLEMENTATION,
        format!("service task {node_id} has no implementation (imported as {origin})"),
        None,
    )
}

/// Whether a claimed job runs an agent, as its work or as its critic, which
/// takes a slot of the agent class instead of the general one. The claim query
/// applies the same rule through `critic_verified`.
pub(super) fn is_agent_job(claimed: &ClaimedProcessJob) -> bool {
    claimed.snapshot.service_snapshots.iter().any(|snapshot| {
        snapshot.info.node_id == claimed.job.node_id
            && snapshot.implementation_kind == ServiceImplementationKind::Agent
    })
}

async fn execute_flow(
    job: &ServiceJob<'_>,
    snapshot: &repository::PinnedServiceSnapshot,
    flow_id: &str,
) -> Result<()> {
    let ServiceJob { pool, dispatcher, worker_id, claimed, cancel, .. } = *job;
    let pinned = PinnedFlowSnapshot {
        flow_id: snapshot.info.flow_id.clone(),
        source_version: snapshot.info.source_version,
        graph_json: snapshot.graph_json.clone(),
        graph_sha256: snapshot.info.graph_sha256.clone(),
    };
    if let Err(error) = crate::flow_engine::node_adapters::activity_result::validate_process_result_binding(
        &pinned.graph_json, job.result_expression)
    {
        return fail_claim(pool, worker_id, claimed, "INVALID_SERVICE_JOB", error, None);
    }
    let authorize = || {
        match dispatcher.authorize_process_flow(flow_id, &claimed.actor.user_id, &claimed.actor.org_id) {
            Ok(_) => AccessCheck::Allowed,
            Err(error @ DispatchError::Denied { .. }) => AccessCheck::Revoked(error.to_string()),
            // A failed read (database error, read-pool timeout) is not a denial.
            Err(_) => AccessCheck::Undecided,
        }
    };
    let mut meta = match dispatcher.authorize_process_flow(
        flow_id,
        &claimed.actor.user_id,
        &claimed.actor.org_id,
    ) {
        Ok(meta) => meta,
        // Nothing ran and nothing is wrong with the process: wait (bounded).
        Err(error) if !matches!(error, DispatchError::Denied { .. }) => {
            repository::defer_job(pool, claimed, worker_id, "FLOW_UNAVAILABLE", now_ms())?;
            return Ok(());
        }
        Err(error) => {
            return fail_claim(
                pool,
                worker_id,
                claimed,
                "SOURCE_ACCESS_REVOKED",
                error,
                None,
            )
        }
    };
    meta.request_id = claimed.request_id.clone();
    meta.correlation_id = Some(claimed.job.instance_id.clone());
    meta.cancel_token = cancel.clone();
    meta.deadline = Some(Instant::now() + job.timeout);
    let mut envelope = FlowEnvelope::empty();
    envelope.payload = FlowValue::Json(
        claimed
            .job
            .input
            .get("payload")
            .context("service input payload missing")?
            .clone(),
    );
    envelope.variables = claimed
        .job
        .input
        .get("variables")
        .and_then(Value::as_object)
        .context("service input variables missing")?
        .iter()
        .map(|(key, value)| (key.clone(), FlowValue::Json(value.clone())))
        .collect();

    // A flow under an SLA policy takes its slot BEFORE the dispatch boundary is
    // committed, and without waiting for one: a job holds its lease while it
    // waits, and the task can be put off instead. Nothing ran yet, so any
    // refusal defers the task for at least the refusal's `retry_after` (bounded,
    // an incident only after `DEFER_DEADLINE_MS`) like a busy addon, instead of
    // failing a run that never started.
    let admission = match dispatcher.admit_pinned_flow(&pinned, &mut meta).await {
        Ok(admission) => admission,
        Err(DispatchError::Overloaded { retry_after_ms, .. }) => {
            repository::defer_job_for(
                pool,
                claimed,
                worker_id,
                "FLOW_OVERLOADED",
                i64::try_from(retry_after_ms).unwrap_or(i64::MAX),
                now_ms(),
            )?;
            return Ok(());
        }
        Err(error) => return fail_claim(pool, worker_id, claimed, "FLOW_ERROR", error, None),
    };
    // The admission is held from before the dispatch boundary; if the boundary
    // is not committed the run never starts, and the slot and the window call
    // go back.
    match begin_dispatch(job, None) {
        Ok(true) => {}
        Ok(false) => {
            admission.forgo();
            return Ok(());
        }
        Err(error) => {
            admission.forgo();
            return Err(error);
        }
    }
    let execution = async {
        pinned_flow_end(
            job,
            dispatcher
                .dispatch_pinned_flow_admitted(&pinned, envelope, meta, admission)
                .await,
        )
    };
    let Some(result) = drive_dispatch(job, &authorize, None, execution).await? else {
        return Ok(());
    };
    super::verification::finish_verified(job, &authorize, result).await
}

/// What a pinned graph's dispatch means for the job, whether the graph is a
/// Flow or a one-block graph.
fn pinned_flow_end(
    job: &ServiceJob<'_>,
    dispatched: std::result::Result<FlowExecutionOutcome, DispatchError>,
) -> ExecutionEnd {
    match dispatched {
        Ok(outcome) if outcome.error.is_none() => ExecutionEnd::Observed {
            result: Box::new(observed_result(
                outcome,
                job.result_expression,
                job.effective,
                job.repeat_extra,
            )),
            recheck: false,
        },
        Ok(outcome) => ExecutionEnd::Failed {
            code: "FLOW_ERROR",
            message: outcome
                .error
                .unwrap_or_else(|| "external effect unconfirmed".to_owned()),
        },
        Err(error @ DispatchError::Denied { .. }) => ExecutionEnd::Revoked(error.to_string()),
        Err(error) => ExecutionEnd::Failed {
            code: "FLOW_ERROR",
            message: error.to_string(),
        },
    }
}

/// Runs one Flow Builder block from the allow-list on the initiator's behalf,
/// through the pinned one-block graph.
///
/// What the block is (type and configuration) is fixed by the publication pin;
/// the code behind the block is whatever the node runs now, which is why the
/// pin is a graph and not a code hash. The pin is read by its structure and must
/// name the block and settings of the service task. Whether the block may still
/// run is authorization: the allow-list, an active initiator in the organization
/// and, for a model block, access to that model, all checked before the dispatch
/// boundary, as is the initiator's token quota. A failed read is "cannot tell",
/// never a revocation: before the boundary it puts the job off, afterwards it
/// leaves the result to the in-transaction source check that publishing it
/// performs anyway.
async fn execute_block(
    job: &ServiceJob<'_>,
    snapshot: &repository::PinnedServiceSnapshot,
    node_type: &str,
    config: &Value,
) -> Result<()> {
    let ServiceJob { pool, dispatcher, worker_id, claimed, cancel, .. } = *job;
    let (user_id, org_id) = (&claimed.actor.user_id, &claimed.actor.org_id);
    let pinned = PinnedFlowSnapshot {
        flow_id: snapshot.info.flow_id.clone(),
        source_version: snapshot.info.source_version,
        graph_json: snapshot.graph_json.clone(),
        graph_sha256: snapshot.info.graph_sha256.clone(),
    };
    let pin_matches = super::blocks::parse_pinned_block(&pinned.graph_json)
        .and_then(|pinned_block| pinned_block.ensure_is(node_type, config));
    if let Err(error) = pin_matches {
        return fail_claim(pool, worker_id, claimed, "INVALID_SERVICE_JOB", error, None);
    }
    let authorize = || match dispatcher.authorize_process_block(node_type, config, user_id, org_id) {
        Ok(_) | Err(BlockAccessError::Unavailable) => AccessCheck::Allowed,
        Err(error) => AccessCheck::Revoked(error.to_string()),
    };
    let calls_service = node_type == external_service::NODE_TYPE;
    if calls_service && external_step::finish_answered(job, &authorize, config).await? {
        return Ok(());
    }
    let mut meta = match dispatcher.authorize_process_block(node_type, config, user_id, org_id) {
        Ok(meta) => meta,
        // Nothing ran and nothing is wrong with the process: wait (bounded).
        Err(BlockAccessError::Unavailable) => {
            repository::defer_job(pool, claimed, worker_id, "BLOCK_UNAVAILABLE", now_ms())?;
            return Ok(());
        }
        Err(error) => {
            return fail_claim(pool, worker_id, claimed, "SOURCE_ACCESS_REVOKED", error, None)
        }
    };
    match dispatcher.process_block_over_quota(node_type, config, user_id, org_id) {
        super::blocks::QuotaCheck::Within => {}
        super::blocks::QuotaCheck::Exceeded => {
            return fail_claim(pool, worker_id, claimed, "TOKEN_QUOTA_EXCEEDED",
                "the initiator's token quota for the block's model is spent", None);
        }
        // The check could not read what it needs: nothing ran, so wait (bounded).
        super::blocks::QuotaCheck::Unavailable => {
            repository::defer_job(pool, claimed, worker_id, "BLOCK_UNAVAILABLE", now_ms())?;
            return Ok(());
        }
    }
    let payload = match super::blocks::block_payload(node_type, &claimed.job.input) {
        Ok(payload) => payload,
        Err(error) => {
            return fail_claim(pool, worker_id, claimed, "BLOCK_INPUT_INVALID", error, None)
        }
    };
    meta.request_id = claimed.request_id.clone();
    meta.correlation_id = Some(claimed.job.instance_id.clone());
    meta.cancel_token = cancel.clone();
    meta.deadline = Some(Instant::now() + job.timeout);
    let mut envelope = FlowEnvelope::empty();
    envelope.payload = payload;
    envelope.variables = claimed
        .job
        .input
        .get("variables")
        .and_then(Value::as_object)
        .context("service input variables missing")?
        .iter()
        .map(|(key, value)| (key.clone(), FlowValue::Json(value.clone())))
        .collect();

    let external = if calls_service {
        let Some(step) = external_step::prepare(job, config)? else { return Ok(()) };
        Some(step)
    } else {
        None
    };
    if !begin_dispatch(job, None)? {
        return Ok(());
    }
    let execution = async {
        let dispatched = dispatcher.dispatch_pinned_synthetic(&pinned, envelope, meta).await;
        match &external {
            Some(step) => step.end(job, dispatched),
            None => pinned_flow_end(job, dispatched),
        }
    };
    let salvage = || external.as_ref()?.answered(job);
    let Some(result) = drive_dispatch(job, &authorize, Some(&salvage), execution).await? else {
        return Ok(());
    };
    super::verification::finish_verified(job, &authorize, result).await
}

/// Runs an addon tool on the instance initiator's behalf.
///
/// The WASM call blocks a thread and cannot be interrupted: cancellation, a
/// timeout or a lost lease abandon the wait, not the call. After a timeout the
/// tool may therefore still complete its effect, which is the `uncertain`
/// outcome the dispatch boundary already records. The per-addon call gate keeps
/// such abandoned calls bounded: its permit lives inside the blocking closure.
///
/// The tool that runs is the CURRENT one. If its bundle or input schema differs
/// from the publication pin the change is recorded in the instance history and
/// the call goes ahead (like a changed agent, a changed tool is not a reason
/// to stop a process); the arguments are checked against the current schema.
async fn execute_tool(
    job: &ServiceJob<'_>,
    snapshot: &repository::PinnedServiceSnapshot,
    addon_id: &str,
    tool_name: &str,
    input_mapping: &BTreeMap<String, String>,
) -> Result<()> {
    let ServiceJob { pool, dispatcher, worker_id, claimed, .. } = *job;
    let (user_id, org_id) = (&claimed.actor.user_id, &claimed.actor.org_id);
    let authorize_tool =
        || dispatcher.authorize_process_tool(addon_id, tool_name, user_id, org_id);
    let authorize = || tool_access(authorize_tool());
    let descriptor = match authorize_tool() {
        Ok(descriptor) => Some(descriptor),
        Err(ToolAccessError::PermissionDenied) => None,
        // The addon is stopped, restarting or briefly elsewhere: nothing ran and
        // nothing is wrong with the process. Wait for it (bounded) like for a
        // busy addon instead of raising an incident.
        Err(ToolAccessError::Unavailable | ToolAccessError::OtherOrganization | ToolAccessError::Missing) => {
            repository::defer_job(pool, claimed, worker_id, "TOOL_UNAVAILABLE", now_ms())?;
            return Ok(());
        }
        Err(error) => {
            return fail_claim(pool, worker_id, claimed, "SOURCE_ACCESS_REVOKED", error, None)
        }
    };
    let Some(descriptor) = descriptor else {
        return report_denied_tool(job, &authorize_tool);
    };
    let arguments = match tool_arguments(&claimed.job.input, input_mapping).and_then(|arguments| {
        check_tool_arguments(&descriptor.input_schema, &arguments)?;
        Ok(arguments)
    }) {
        Ok(arguments) => arguments,
        Err(error) => {
            return fail_claim(pool, worker_id, claimed, "TOOL_ARGUMENTS_INVALID", error, None)
        }
    };
    let host = dispatcher
        .process_tool_host()
        .context("addon tool host disappeared after authorization")?;
    let Some(permit) = dispatcher.process_tool_gate().try_acquire(addon_id) else {
        // Nothing ran: the job waits and is claimed again once the backoff has
        // passed (and raises an incident only after `DEFER_DEADLINE_MS`).
        repository::defer_job(pool, claimed, worker_id, "TOOL_BUSY", now_ms())?;
        return Ok(());
    };

    // The drift note is written in the same transaction as the boundary, so a
    // claim that never gets to run leaves none behind and a failed note cannot
    // leave a boundary for a call that never happens.
    if !begin_dispatch(job, tool_drift(&snapshot.graph_json, &descriptor)?)? {
        return Ok(());
    }
    let execution = async {
        let call = {
            let (addon, tool, user, org, request) = (
                addon_id.to_owned(),
                tool_name.to_owned(),
                user_id.clone(),
                org_id.clone(),
                claimed.request_id.clone(),
            );
            tokio::task::spawn_blocking(move || {
                // Held until the guest really returns, even if nobody waits any more.
                let _permit = permit;
                host.call(&addon, &tool, arguments, &user, &org, &request)
            })
        };
        let outcome = match call.await {
            Ok(outcome) => outcome.map_err(|error| format!("{error:#}")),
            Err(join) => Err(format!("addon tool call did not finish: {join}")),
        };
        let recheck = outcome.is_err();
        ExecutionEnd::Observed {
            result: Box::new(observed_tool_result(
                outcome,
                &tentaflow_protocol::processes::tool_source_ref(addon_id, tool_name),
                job.result_expression,
                job.effective,
                job.repeat_extra,
            )),
            recheck,
        }
    };
    let Some(result) = drive_dispatch(job, &authorize, None, execution).await? else {
        return Ok(());
    };
    super::verification::finish_verified(job, &authorize, result).await
}

/// Compares the pinned tool with the one about to run.
fn tool_drift(
    pin_json: &str,
    current: &super::tool_host::ProcessToolDescriptor,
) -> Result<Option<Value>> {
    let pin: Value = serde_json::from_str(pin_json).context("tool pin is not valid JSON")?;
    let current_digest = super::tool_host::tool_schema_digest(&current.input_schema)?;
    if pin["bundle_hash"] == current.bundle_hash.as_str()
        && pin["input_schema_digest"] == current_digest.as_str()
    {
        return Ok(None);
    }
    Ok(Some(json!({
        "pinned_bundle_hash": pin["bundle_hash"],
        "current_bundle_hash": current.bundle_hash,
        "pinned_input_schema_digest": pin["input_schema_digest"],
        "current_input_schema_digest": current_digest,
    })))
}

/// A permission is something a person can grant, so a denial becomes human work
/// instead of an incident. Nothing is called, and the dispatch boundary and the
/// result are written together: a crash can never leave a boundary behind for a
/// call that did not happen.
fn report_denied_tool(
    job: &ServiceJob<'_>,
    authorize_tool: &(dyn Fn() -> std::result::Result<super::tool_host::ProcessToolDescriptor, ToolAccessError> + Send + Sync),
) -> Result<()> {
    let ServiceJob { pool, worker_id, claimed, .. } = *job;
    if !precheck_dispatch(job)? {
        return Ok(());
    }
    let result = ObservedActivityResult {
        result: ActivityResult {
            outcome: ActivityOutcome::NeedsHuman,
            code: Some("TOOL_PERMISSION_DENIED".into()),
            summary: "The process initiator may not call this addon tool".into(),
            outputs: json!({}),
            evidence: Vec::new(),
        },
        origin: ActivityResultOrigin::Platform,
        expression_observation: None,
        verification: None,
    };
    if repository::commit_boundary_and_observe(pool, claimed, worker_id, &result, now_ms())?
        .is_none()
    {
        return Ok(());
    }
    // The denial is the very thing being reported, so publishing it must not be
    // blocked by it; every other loss of access still blocks.
    let authorize_reporting_denial = || match authorize_tool() {
        Err(ToolAccessError::PermissionDenied) => AccessCheck::Allowed,
        other => tool_access(other),
    };
    finish_observed(job, &authorize_reporting_denial, result)
}

/// Cancellation check and lease confirmation. `false` means the job was failed
/// or lost and the caller must stop.
fn precheck_dispatch(job: &ServiceJob<'_>) -> Result<bool> {
    let ServiceJob { pool, worker_id, claimed, cancel, .. } = *job;
    // Cancellation may commit between the claim and running-handle registration.
    // Check the durable claim after registration, before polling the executor.
    if cancel.is_cancelled() {
        fail_claim(
            pool,
            worker_id,
            claimed,
            "INTERRUPTED",
            "the worker was cancelled before executing the service task",
            None,
        )?;
        return Ok(false);
    }
    renew_lease(job)
}

/// The precheck plus the committed dispatch boundary, which precedes the first
/// poll of any external effect.
pub(super) fn begin_dispatch(job: &ServiceJob<'_>, drift: Option<Value>) -> Result<bool> {
    if !precheck_dispatch(job)? {
        return Ok(false);
    }
    repository::commit_job_dispatch_boundary_noting(
        job.pool,
        job.claimed,
        job.worker_id,
        now_ms(),
        drift,
    )
}

/// How an executor's own durable work can still end a step that is being
/// abandoned: a step whose source has already recorded its result (an agent that
/// reported) must end with it, not with an incident about an outcome that is on
/// record. `None` for a source that records nothing before it returns.
pub(super) type Salvage<'a> = Option<&'a (dyn Fn() -> Option<ObservedActivityResult> + Send + Sync)>;

fn salvaged(salvage: Salvage<'_>) -> Option<ObservedActivityResult> {
    salvage.and_then(|find| find())
}

enum Renewal {
    Held,
    Stopped,
    Salvaged(Box<ObservedActivityResult>),
}

/// Extends the lease. On a lost lease or a repository error the worker is
/// cancelled and the claim failed, unless the source already holds its result.
fn renew_lease_or_salvage(job: &ServiceJob<'_>, salvage: Salvage<'_>) -> Result<Renewal> {
    let ServiceJob { pool, worker_id, claimed, cancel, .. } = *job;
    let (code, message) = match repository::renew_job_lease(
        pool,
        &claimed.job.job_id,
        claimed.job.attempt,
        claimed.job.fence,
        worker_id,
        now_ms(),
    ) {
        Ok(true) => return Ok(Renewal::Held),
        Ok(false) => (
            "LEASE_LOST",
            "service job no longer owns its execution lease".to_owned(),
        ),
        Err(error) => ("SOURCE_ACCESS_REVOKED", error.to_string()),
    };
    cancel.cancel();
    if let Some(result) = salvaged(salvage) {
        return Ok(Renewal::Salvaged(Box::new(result)));
    }
    fail_claim(pool, worker_id, claimed, code, message, None)?;
    Ok(Renewal::Stopped)
}

/// Extends the lease. `false` means the claim was failed and the caller stops.
fn renew_lease(job: &ServiceJob<'_>) -> Result<bool> {
    Ok(matches!(renew_lease_or_salvage(job, None)?, Renewal::Held))
}

/// Waits for the execution while renewing the lease, re-checking access and
/// honouring cancellation and the timeout. `None` means the claim was failed, or
/// that the result comes later.
pub(super) async fn drive_dispatch(
    job: &ServiceJob<'_>,
    authorize: Authorize<'_>,
    salvage: Salvage<'_>,
    execution: impl std::future::Future<Output = ExecutionEnd>,
) -> Result<Option<ObservedActivityResult>> {
    let ServiceJob { pool, worker_id, claimed, cancel, .. } = *job;
    let mut renewal =
        tokio::time::interval_at(tokio::time::Instant::now() + LEASE_RENEWAL, LEASE_RENEWAL);
    renewal.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(execution);
    let timeout = tokio::time::sleep(job.timeout);
    tokio::pin!(timeout);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                if let Some(result) = salvaged(salvage) {
                    return Ok(Some(result));
                }
                fail_claim(pool, worker_id, claimed, "INTERRUPTED", "the worker was cancelled before its external effect was confirmed", None)?;
                return Ok(None);
            }
            _ = renewal.tick() => {
                if let AccessCheck::Revoked(error) = authorize() {
                    cancel.cancel();
                    fail_claim(pool, worker_id, claimed, "SOURCE_ACCESS_REVOKED", error, None)?;
                    return Ok(None);
                }
                match renew_lease_or_salvage(job, salvage)? {
                    Renewal::Held => {}
                    Renewal::Stopped => return Ok(None),
                    Renewal::Salvaged(result) => return Ok(Some(*result)),
                }
            }
            _ = &mut timeout => {
                cancel.cancel();
                if let Some(result) = salvaged(salvage) {
                    return Ok(Some(result));
                }
                fail_claim(pool, worker_id, claimed, "SERVICE_TIMEOUT",
                    "the service task exceeded its configured timeout after dispatch", None)?;
                return Ok(None);
            }
            end = &mut execution => {
                match end {
                    ExecutionEnd::Observed { result, recheck } => {
                        if recheck {
                            if let AccessCheck::Revoked(error) = authorize() {
                                fail_claim(pool, worker_id, claimed, "SOURCE_ACCESS_REVOKED", error, None)?;
                                return Ok(None);
                            }
                        }
                        return Ok(Some(*result));
                    }
                    ExecutionEnd::Failed { code, message } => {
                        match authorize() {
                            AccessCheck::Revoked(denial) => fail_claim(pool, worker_id, claimed,
                                "SOURCE_ACCESS_REVOKED", denial, None)?,
                            AccessCheck::Allowed | AccessCheck::Undecided =>
                                fail_claim(pool, worker_id, claimed, code, message, None)?,
                        }
                        return Ok(None);
                    }
                    ExecutionEnd::Revoked(message) => {
                        fail_claim(pool, worker_id, claimed, "SOURCE_ACCESS_REVOKED", message, None)?;
                        return Ok(None);
                    }
                    ExecutionEnd::Waits => return Ok(None),
                }
            }
        }
    }
}

/// What the attempt budget ran out against: a busy store is not a concurrent
/// transition, and the incident has to say which one it was.
fn exhausted_attempts_failure(store_busy: bool) -> (&'static str, &'static str) {
    if store_busy {
        ("STORE_BUSY", "the process store stayed busy and prevented result publication")
    } else {
        ("REVISION_CONFLICT", "concurrent process transitions prevented result publication")
    }
}

/// Records the observed result and publishes it. A revision conflict only
/// recalculates the transition from the already observed result; it never
/// repeats the external execution.
pub(super) fn finish_observed(
    job: &ServiceJob<'_>,
    authorize: Authorize<'_>,
    result: ObservedActivityResult,
) -> Result<()> {
    let ServiceJob { pool, dispatcher, worker_id, claimed, .. } = *job;
    match repository::record_job_observation(pool, claimed, worker_id, &result, now_ms())? {
        repository::JobObservationState::Observed => {}
        repository::JobObservationState::Blocked | repository::JobObservationState::Accepted => {
            return Ok(());
        }
    }

    // A CAS retry only recalculates transitions from the already observed result.
    // It never repeats an external flow execution.
    let mut store_busy = false;
    for _ in 0..8 {
        let current =
            match repository::runtime_snapshot(pool, &claimed.actor, &claimed.job.instance_id) {
                Ok(current) => current,
                // Only a denial is a verdict on the actor. A busy store says
                // nothing about the recorded result, and any other failure is a
                // failed acceptance that leaves it acceptable.
                Err(error) if repository::is_retryable_acceptance(&error) => {
                    store_busy = repository::is_store_busy(&error);
                    continue;
                }
                Err(error) => return fail_acceptance(pool, worker_id, claimed, &result, error),
            };
        let Some(job) = current
            .jobs
            .iter()
            .find(|job| job.job_id == claimed.job.job_id)
        else {
            return Ok(());
        };
        if job.status != "running"
            || job.attempt != claimed.job.attempt
            || job.fence != claimed.job.fence
        {
            return Ok(());
        }
        match authorize() {
            AccessCheck::Allowed => {}
            AccessCheck::Revoked(error) => {
                return fail_claim(
                    pool,
                    worker_id,
                    claimed,
                    "SOURCE_ACCESS_REVOKED",
                    error,
                    Some(&result),
                );
            }
            // The result is durably recorded. "Cannot tell yet" must not turn
            // it into a final block: the deferred recovery pass applies it once
            // the addon answers again.
            AccessCheck::Undecided => return Ok(()),
        }
        let at_ms = now_ms();
        let escalation_boundary = if result.origin == ActivityResultOrigin::Contract
            && result.result.outcome == ActivityOutcome::NeedsHuman
        {
            let open = current.subscriptions.iter().filter(|sub|
                sub.kind == tentaflow_protocol::processes::ProcessSubscriptionKind::BoundaryEscalation
                    && sub.status == tentaflow_protocol::processes::ProcessSubscriptionStatus::Open
                    && sub.scope_id == job.scope_id && sub.token_id == job.token_id)
                .collect::<Vec<_>>();
            open.iter()
                .find(|sub| {
                    sub.escalation_code.is_some() && sub.escalation_code == result.result.code
                })
                .or_else(|| open.iter().find(|sub| sub.escalation_code.is_none()))
                .map(|sub| sub.node_id.clone())
        } else {
            None
        };
        // The trial plan must see the approval as the acceptance will, or an
        // approval withdrawn since the verdict fails to map instead of going
        // to a person.
        let approval_withdrawn = match repository::observation_approval_withdrawn(
            pool, &claimed.actor, &result) {
            Ok(withdrawn) => withdrawn,
            Err(error) if repository::is_retryable_acceptance(&error) => {
                store_busy = repository::is_store_busy(&error);
                continue;
            }
            Err(error) => return fail_acceptance(pool, worker_id, claimed, &result, error),
        };
        let (plan, retained_escalation_failure) = match plan_job_result(&current, job, &result, approval_withdrawn, at_ms, None) {
            Ok(plan) => (plan, false),
            Err(error) if script_infrastructure(&error) => {
                repository::record_observed_script_infrastructure_failure(
                    pool, claimed, worker_id, &result, &error, now_ms())?;
                return Ok(());
            }
            Err(error) if escalation_boundary.is_some() => {
                (super::runtime::plan_retained_escalation_incident(
                    &current,
                    job,
                    &result,
                    escalation_boundary
                        .as_deref()
                        .context("selected escalation disappeared")?,
                    &error.to_string(),
                    at_ms,
                )?, true)
            }
            Err(error) => {
                return fail_claim(
                    pool,
                    worker_id,
                    claimed,
                    "TRANSITION_ERROR",
                    error,
                    Some(&result),
                )
            }
        };
        match repository::accept_job_result(
            pool,
            &claimed.actor,
            &job.job_id,
            job.attempt,
            job.fence,
            worker_id,
            &result,
            current.instance.revision,
            if retained_escalation_failure {
                repository::ProcessPlanInput::Supplied(&plan)
            } else {
                repository::ProcessPlanInput::Canonical
            },
            at_ms,
        ) {
            Ok(committed) => {
                super::runtime::signal_cancelled_claims(dispatcher, &committed.cancelled_claims);
                return Ok(());
            }
            Err(error) if script_infrastructure(&error) => {
                repository::record_observed_script_infrastructure_failure(
                    pool, claimed, worker_id, &result, &error, now_ms())?;
                return Ok(());
            }
            Err(error)
                if repository::is_result_refusal(&error)
                    && escalation_boundary.is_some()
                    && plan
                        .events
                        .iter()
                        .any(|event| event.kind == "escalation_caught") =>
            {
                let fallback = super::runtime::plan_retained_escalation_incident(
                    &current,
                    job,
                    &result,
                    escalation_boundary
                        .as_deref()
                        .context("selected escalation disappeared")?,
                    &error.to_string(),
                    at_ms,
                )?;
                match repository::accept_job_result(
                    pool,
                    &claimed.actor,
                    &job.job_id,
                    job.attempt,
                    job.fence,
                    worker_id,
                    &result,
                    current.instance.revision,
                    repository::ProcessPlanInput::Supplied(&fallback),
                    at_ms,
                ) {
                    Ok(committed) => {
                        super::runtime::signal_cancelled_claims(
                            dispatcher,
                            &committed.cancelled_claims,
                        );
                        return Ok(());
                    }
                    Err(failure) if script_infrastructure(&failure) => {
                        repository::record_observed_script_infrastructure_failure(
                            pool, claimed, worker_id, &result, &failure, now_ms())?;
                        return Ok(());
                    }
                    Err(failure) if repository::is_result_refusal(&failure) => {
                        return fail_claim(
                            pool,
                            worker_id,
                            claimed,
                            "RESULT_REJECTED",
                            failure,
                            Some(&result),
                        )
                    }
                    Err(failure) if repository::is_acceptance_held(&failure) => return Ok(()),
                    Err(failure) if repository::is_retryable_acceptance(&failure) => {
                        store_busy = repository::is_store_busy(&failure);
                        continue;
                    }
                    Err(failure) => return fail_acceptance(pool, worker_id, claimed, &result, failure),
                }
            }
            Err(error) if repository::is_result_refusal(&error) => {
                return fail_claim(
                    pool,
                    worker_id,
                    claimed,
                    "RESULT_REJECTED",
                    error,
                    Some(&result),
                )
            }
            Err(error) if repository::is_acceptance_held(&error) => return Ok(()),
            // A lost race or a busy store: the result is still recorded, so plan it again.
            Err(error) if repository::is_retryable_acceptance(&error) => {
                    store_busy = repository::is_store_busy(&error);
                    continue;
                }
            Err(error) => return fail_acceptance(pool, worker_id, claimed, &result, error),
        }
    }
    let (code, message) = exhausted_attempts_failure(store_busy);
    fail_claim(pool, worker_id, claimed, code, message, Some(&result))
}

#[cfg(test)]
mod acceptance_failure_tests;

#[cfg(test)]
mod tests {
    use super::super::runtime::test_support::*;
    use super::*;
    use tentaflow_protocol::processes::{ActivityVerification, ProcessInstanceStatus, ProcessNode, ProcessNodeKind};

    async fn execute(fixture: &Fixture, worker: &str) -> ClaimedProcessJob {
        let claimed = repository::claim_job(&fixture.db, worker, now_ms())
            .unwrap()
            .expect("claim persisted service");
        execute_claimed(
            &fixture.db,
            fixture.dispatcher(),
            worker,
            claimed.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        claimed
    }

    fn record_observed_effect(
        fixture: &Fixture,
        claimed: &ClaimedProcessJob,
        worker: &str,
        observed: &ObservedActivityResult,
    ) {
        assert_eq!(repository::record_job_observation(
            &fixture.db, claimed, worker, observed, now_ms()
        ).unwrap(), repository::JobObservationState::Observed);
    }

    async fn observe_effect(fixture: &Fixture, claimed: &ClaimedProcessJob) -> ActivityResult {
        let source = &claimed.snapshot.service_snapshots[0];
        let pinned = PinnedFlowSnapshot {
            flow_id: source.info.flow_id.clone(),
            source_version: source.info.source_version,
            graph_json: source.graph_json.clone(),
            graph_sha256: source.info.graph_sha256.clone(),
        };
        let mut meta = fixture
            .dispatcher()
            .authorize_process_flow(
                &pinned.flow_id,
                &claimed.actor.user_id,
                &claimed.actor.org_id,
            )
            .unwrap();
        meta.request_id = claimed.request_id.clone();
        meta.correlation_id = Some(claimed.job.instance_id.clone());
        let mut envelope =
            FlowEnvelope::with_payload(FlowValue::Json(claimed.job.input["payload"].clone()));
        envelope.variables = claimed.job.input["variables"].as_object().unwrap().iter()
            .map(|(key, value)| (key.clone(), FlowValue::Json(value.clone()))).collect();
        normalize_outcome(
            fixture
                .dispatcher()
                .dispatch_pinned_flow(&pinned, envelope, meta)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn observed_effect_before_crash_resumes_once_without_redispatch_or_direct_retry(
    ) {
        let at_ms = chrono::Utc::now().timestamp_millis();
        let fixture = Fixture::new();
        let flow_id = flow(&fixture.db, &fixture.owner, &graph("observed", None));
        let started = start_model(
            &fixture,
            &service_model(
                &flow_id,
                ActivityVerification::Condition {
                    expression: "true".into(),
                },
            ),
        );
        let claim = repository::claim_job(&fixture.db, "lost-worker", now_ms())
            .unwrap()
            .unwrap();
        assert!(repository::commit_job_dispatch_boundary(&fixture.db, &claim,
            "lost-worker", now_ms()).unwrap());
        let observed = observe_effect(&fixture, &claim).await;
        let observed = crate::processes::repository::ObservedActivityResult {
            result: observed,
            origin: crate::processes::repository::ActivityResultOrigin::Envelope,
            expression_observation: None,
            verification: None,
        };
        assert!(matches!(repository::record_job_observation(&fixture.db, &claim,
            "lost-worker", &observed, now_ms()).unwrap(),
            repository::JobObservationState::Observed));
        let path = fixture.directory.path().join("processes.db");
        let actor = fixture.owner.clone();
        let Fixture {
            directory,
            db,
            router,
            participant,
            ..
        } = fixture;
        drop(router);
        drop(db);
        let db = crate::db::init(&path).unwrap();
        assert_eq!(repository::recover_jobs(&db, None, now_ms(), &repository::no_tool_authority).unwrap(), 1);
        assert_eq!(repository::recover_jobs(&db, None, now_ms(), &repository::no_tool_authority).unwrap(), 0);
        assert!(repository::claim_job(&db, "replacement", now_ms())
            .unwrap()
            .is_none());
        let accepted =
            repository::get_instance(&db, &actor, &started.instance_id, None).unwrap();
        assert_eq!(accepted.status, ProcessInstanceStatus::Completed);
        assert_eq!(
            crate::db::repository::list_flow_executions_for_flow(&db, &flow_id, 100)
                .unwrap()
                .len(),
            1
        );
        repository::accept_job_result(
            &db,
            &actor,
            &claim.job.job_id,
            claim.job.attempt,
            claim.job.fence,
            "lost-worker",
            &observed,
            claim.snapshot.instance.revision,
            repository::ProcessPlanInput::Canonical,
            at_ms
        )
        .unwrap();
        assert!(repository::retry_job(
            &db,
            &actor,
            &stamp("deny direct retry after original observation"),
            &started.instance_id,
            &claim.job.job_id,
            accepted.revision,
        ).map(|outcome| outcome.instance)
        .is_err());
        assert_eq!(
            repository::get_instance(&db, &actor, &started.instance_id, None)
                .unwrap()
                .status,
            ProcessInstanceStatus::Completed
        );
        assert_eq!(
            crate::db::repository::list_flow_executions_for_flow(&db, &flow_id, 100)
                .unwrap()
                .len(),
            1
        );
        drop((directory, participant));
    }

    #[tokio::test]
    async fn interrupting_boundary_resolves_preexisting_service_uncertainty_once() {
        let fixture = Fixture::new();
        let flow_id = flow(&fixture.db, &fixture.owner, &graph("uncertain-boundary", None));
        let mut model = service_model(&flow_id,
            ActivityVerification::Condition { expression: "true".into() });
        model.timer_timezone = Some("UTC".into());
        model.nodes.push(ProcessNode {
            id: "ServiceDeadline".into(), name: "Service deadline".into(),
            kind: ProcessNodeKind::BoundaryTimer {
                attached_to_id: "Service".into(), cancel_activity: true,
                timer: tentaflow_protocol::processes::ProcessTimerSpec::Duration { seconds: 1 },
            },
            repeat: None, activity_io: None,
        });
        model.sequence_flows.push(edge("DeadlineEnd", "ServiceDeadline", "End_1"));
        let started = start_model(&fixture, &model);
        let worker = "uncertain-boundary-worker";
        let claim = repository::claim_job(&fixture.db, worker, now_ms()).unwrap().unwrap();
        assert!(repository::commit_job_dispatch_boundary(&fixture.db, &claim,
            worker, now_ms()).unwrap());
        let observed = repository::ObservedActivityResult {
            result: observe_effect(&fixture, &claim).await,
            origin: repository::ActivityResultOrigin::Envelope,
            expression_observation: None,
            verification: None,
        };
        assert!(repository::fail_job(&fixture.db, &claim.job.job_id, claim.job.attempt,
            claim.job.fence, worker, "INTERRUPTED", "original worker stopped",
            now_ms(), None).unwrap());
        let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner,
            &started.instance_id).unwrap();
        assert_eq!(snapshot.instance.status, ProcessInstanceStatus::Incident);
        let timer = snapshot.timers.iter().find(|timer|
            timer.node_id == "ServiceDeadline"
                && timer.status == tentaflow_protocol::processes::ProcessTimerStatus::Pending)
            .unwrap();
        let due = timer.due_at_ms.unwrap() + 1;
        let candidate = repository::due_timers(&fixture.db, due, 32).unwrap()
            .into_iter().find(|row| row.timer_id == timer.timer_id).unwrap();
        let timer_snapshot = repository::timer_snapshot(&fixture.db, &candidate).unwrap();
        let plan = super::super::timers::plan_timer_fire(&timer_snapshot, due, None, None).unwrap();
        assert_eq!(plan.closed_service_dispatches.len(), 1);
        assert_eq!(plan.closed_service_dispatches[0].source.phase, "uncertain");
        assert_eq!(plan.events[plan.closed_service_dispatches[0].event_index].kind,
            "incident_resolved");
        let before = super::super::signal_proof_tests::all_transition_rows(&fixture);
        let mut forged = plan.clone();
        forged.closed_service_dispatches[0].incident_id = uuid::Uuid::new_v4().to_string();
        assert!(repository::fire_timer(&fixture.db, &candidate, &fixture.owner,
            Some(snapshot.instance.revision), repository::ProcessPlanInput::Supplied(&forged),
            due).is_err());
        assert_eq!(super::super::signal_proof_tests::all_transition_rows(&fixture), before);
        let incident_id = &plan.closed_service_dispatches[0].incident_id;
        assert_eq!(plan.resolve_incident_ids.iter().filter(|id|
            id.as_str() == incident_id.as_str()).count(), 1);
        let mut duplicate_resolution = plan.clone();
        duplicate_resolution.resolve_incident_ids.push(incident_id.clone());
        assert!(repository::fire_timer(&fixture.db, &candidate, &fixture.owner,
            Some(snapshot.instance.revision),
            repository::ProcessPlanInput::Supplied(&duplicate_resolution), due).is_err());
        assert_eq!(super::super::signal_proof_tests::all_transition_rows(&fixture), before);
        let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
        let completed = repository::fire_timer(&reopened, &candidate, &fixture.owner,
            Some(snapshot.instance.revision), repository::ProcessPlanInput::Supplied(&plan),
            due).unwrap().unwrap();
        assert_eq!(completed.instance.status, ProcessInstanceStatus::Completed);
        let history = repository::list_events(&reopened, &fixture.owner,
            &started.instance_id, 0, 200).unwrap().0;
        assert_eq!(history.iter().filter(|event|
            event.kind == "incident" && event.data["code"] == "EXTERNAL_OUTCOME_UNCERTAIN")
            .count(), 1);
        assert_eq!(history.iter().filter(|event|
            event.kind == "incident_resolved"
                && event.data["resolution_reason"] == "activity_cancelled_after_dispatch")
            .count(), 1);
        assert!(matches!(repository::record_job_observation(&reopened, &claim,
            worker, &observed, due.checked_add(1).unwrap()).unwrap(),
            repository::JobObservationState::Blocked));
        assert_eq!(repository::get_instance(&reopened, &fixture.owner,
            &started.instance_id, None).unwrap().status, ProcessInstanceStatus::Completed);
        assert_eq!(crate::db::repository::list_flow_executions_for_flow(
            &reopened, &flow_id, 100).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn queued_revocation_and_cancelled_claim_never_publish_a_late_result() {
        let at_ms = chrono::Utc::now().timestamp_millis();
        let fixture = Fixture::new();
        let flow_id = flow(&fixture.db, &fixture.owner, &graph("authorized", None));
        let started = start_model(
            &fixture,
            &service_model(
                &flow_id,
                ActivityVerification::Condition {
                    expression: "true".into(),
                },
            ),
        );
        crate::db::repository::resource_permissions::set(
            &fixture.db,
            "flow",
            &flow_id,
            "user",
            &fixture.owner.user_id,
            "deny",
        )
        .unwrap();
        assert!(
            repository::claim_job(&fixture.db, "revoked-worker", now_ms())
                .unwrap()
                .is_none()
        );
        let denied =
            repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None)
                .unwrap();
        assert_eq!(denied.status, ProcessInstanceStatus::Incident);
        assert_eq!(denied.incidents[0].code, "SOURCE_ACCESS_REVOKED");
        assert!(
            crate::db::repository::list_flow_executions_for_flow(&fixture.db, &flow_id, 10)
                .unwrap()
                .is_empty()
        );
        crate::db::repository::resource_permissions::set(
            &fixture.db,
            "flow",
            &flow_id,
            "user",
            &fixture.owner.user_id,
            "allow",
        )
        .unwrap();
        let job_id = denied.incidents[0].job_id.as_ref().unwrap();
        repository::retry_job(
            &fixture.db,
            &fixture.owner,
            &stamp("restore source and retry"),
            &started.instance_id,
            job_id,
            denied.revision,
        ).map(|outcome| outcome.instance)
        .unwrap();
        let claim = repository::claim_job(&fixture.db, "cancelled-worker", now_ms())
            .unwrap()
            .unwrap();
        assert!(repository::commit_job_dispatch_boundary(&fixture.db, &claim,
            "cancelled-worker", now_ms()).unwrap());
        let observed = observe_effect(&fixture, &claim).await;
        record_observed_effect(&fixture, &claim, "cancelled-worker", &ObservedActivityResult {
            result: observed.clone(),
            origin: ActivityResultOrigin::Envelope,
            expression_observation: None,
            verification: None,
        });
        let plan = plan_recorded_result(&fixture, &claim,
            &ObservedActivityResult {
                result: observed.clone(),
                origin: ActivityResultOrigin::Envelope,
                expression_observation: None,
                verification: None,
            }, at_ms).unwrap();
        let current =
            repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None)
                .unwrap();
        repository::cancel_instance(
            &fixture.db,
            &fixture.owner,
            &stamp("cancel before result"),
            &started.instance_id,
            current.revision,
        )
        .unwrap()
        .instance;
        let events =
            repository::list_events(&fixture.db, &fixture.owner, &started.instance_id, 0, 200)
                .unwrap()
                .0;
        assert!(!repository::renew_job_lease(
            &fixture.db,
            &claim.job.job_id,
            claim.job.attempt,
            claim.job.fence,
            "cancelled-worker",
            now_ms()
        )
        .unwrap());
        assert!(repository::accept_job_result(
            &fixture.db,
            &fixture.owner,
            &claim.job.job_id,
            claim.job.attempt,
            claim.job.fence,
            "cancelled-worker",
            &crate::processes::repository::ObservedActivityResult {
                result: (observed).clone(),
                origin: crate::processes::repository::ActivityResultOrigin::Envelope,
                expression_observation: None,
                verification: None,
            },
            current.revision,
            repository::ProcessPlanInput::Supplied(&plan),
            at_ms
        )
        .is_err());
        assert!(!repository::fail_job(
            &fixture.db,
            &claim.job.job_id,
            claim.job.attempt,
            claim.job.fence,
            "cancelled-worker",
            "INTERRUPTED",
            "late worker",
            now_ms(),
            None
        )
        .unwrap());
        assert_eq!(
            repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None)
                .unwrap()
                .status,
            ProcessInstanceStatus::Cancelled
        );
        assert_eq!(
            repository::list_events(&fixture.db, &fixture.owner, &started.instance_id, 0, 200)
                .unwrap()
                .0,
            events
        );
    }

    #[tokio::test]
    async fn current_acl_is_rechecked_after_actual_service_execution_has_started() {
        let fixture = Fixture::new();
        let flow_id = flow(
            &fixture.db,
            &fixture.owner,
            &graph("not publishable", Some(500)),
        );
        let started = start_model(
            &fixture,
            &service_model(
                &flow_id,
                ActivityVerification::Condition {
                    expression: "true".into(),
                },
            ),
        );
        let claim = repository::claim_job(&fixture.db, "running-worker", now_ms())
            .unwrap()
            .unwrap();
        let claimed_job = claim.job.clone();
        let db = fixture.db.clone();
        let dispatcher = fixture.dispatcher().clone();
        let task = tokio::spawn(async move {
            execute_claimed(
                &db,
                &dispatcher,
                "running-worker",
                claim,
                CancellationToken::new(),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !crate::db::repository::list_flow_executions_for_flow(&fixture.db, &flow_id, 10)
                    .unwrap()
                    .is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("observe actual flow execution row before revoking access");
        crate::db::repository::resource_permissions::set(
            &fixture.db,
            "flow",
            &flow_id,
            "user",
            &fixture.owner.user_id,
            "deny",
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let current =
            repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None)
                .unwrap();
        assert_eq!(current.status, ProcessInstanceStatus::Incident);
        assert_eq!(current.incidents[0].code, "EXTERNAL_OUTCOME_UNCERTAIN");
        assert!(!current.can_retry);
        assert_eq!(
            current.incidents[0].job_id.as_deref(),
            Some(claimed_job.job_id.as_str())
        );
        assert!(current.variables.get("answer").is_none());
        assert_eq!(current.variables, started.variables);
        let snapshot =
            repository::runtime_snapshot(&fixture.db, &fixture.owner, &started.instance_id)
                .unwrap();
        let retained_job = snapshot
            .jobs
            .iter()
            .find(|job| job.job_id == claimed_job.job_id)
            .unwrap();
        assert_eq!(retained_job.status, "running");
        assert_eq!(retained_job.attempt, claimed_job.attempt);
        assert_eq!(retained_job.fence, claimed_job.fence);
        assert_eq!(retained_job.worker_id.as_deref(), Some("running-worker"));
        assert!(retained_job.lease_until_ms.is_none());
        assert!(retained_job.result.is_none() && retained_job.result_origin.is_none());
        let invocation: (String, String, String, String, u32, i64, String, i64, Option<String>, Option<String>) = fixture.db.read().unwrap()
            .query_row("SELECT invocation_id,stable_request_id,phase,dispatch_evidence,dispatch_attempt,dispatch_fence,dispatch_worker_id,dispatch_committed_at_ms,observed_result_json,reserved_result_event_id FROM bpmn_service_invocations WHERE job_id=?1",
                [&claimed_job.job_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?,row.get(9)?)))
            .unwrap();
        assert_eq!(invocation.0, invocation.1);
        assert_eq!((invocation.2.as_str(), invocation.3.as_str(), invocation.4,
            invocation.5, invocation.6.as_str()),
            ("uncertain", "committed_boundary", claimed_job.attempt,
                claimed_job.fence as i64, "running-worker"));
        assert!(invocation.7 > 0);
        assert!(invocation.8.is_none() && invocation.9.is_none());
        assert!(snapshot
            .tokens
            .iter()
            .any(|token| { token.token_id == claimed_job.token_id && token.status == "waiting" }));
        assert!(snapshot.user_tasks.is_empty());
        let executions =
            crate::db::repository::list_flow_executions_for_flow(&fixture.db, &flow_id, 10)
                .unwrap();
        assert_eq!(executions.len(), 1);
        assert_eq!(executions[0].status.as_deref(), Some("completed"));
        assert!(executions[0].total_latency_ms.unwrap() >= 0);
        let history =
            repository::list_events(&fixture.db, &fixture.owner, &started.instance_id, 0, 200)
                .unwrap()
                .0;
        assert!(history.iter().all(|event| event.kind != "service_result"
            && event.kind != "job_failed"));
        let uncertain = history
            .iter()
            .filter(|event| event.kind == "incident"
                && event.data["code"] == "EXTERNAL_OUTCOME_UNCERTAIN")
            .collect::<Vec<_>>();
        assert_eq!(uncertain.len(), 1);
        assert_eq!(uncertain[0].data["job_id"], claimed_job.job_id);
        assert_eq!(uncertain[0].data["reason"], "SOURCE_ACCESS_REVOKED");
        assert!(history.iter().all(|event| !matches!(
            event.kind.as_str(),
            "verification_passed"
                | "verification_created"
                | "verification_approved"
                | "job_success"
                | "scope_completed"
                | "end_reached"
                | "instance_completed"
                | "business_error_caught"
        )));
        let retained_rows = super::super::call_tests::transition_rows(&fixture);
        let reopened_db = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
        let reopened = repository::get_instance(&reopened_db, &fixture.owner,
            &started.instance_id, None).unwrap();
        assert_eq!(reopened.status, ProcessInstanceStatus::Incident);
        assert!(!reopened.can_retry);
        assert_eq!(repository::recover_jobs(&reopened_db, None, now_ms(), &repository::no_tool_authority).unwrap(), 0);
        assert_eq!(super::super::call_tests::transition_rows(&fixture), retained_rows);
        assert_eq!(crate::db::repository::list_flow_executions_for_flow(
            &reopened_db, &flow_id, 10).unwrap().len(), 1);
    }

    fn business_graph(result: Value) -> String {
        json!({"nodes":[{"id":"trigger","type":"trigger","config":{"output_mapping":{"actual_result":result.to_string()}}},{"id":"output","type":"output","config":{}}],"edges":[{"from":"trigger","to":"output","from_port":"text","to_port":"text"}],"variables":[{"name":"actual_result","type":"json"}]}).to_string()
    }
    fn error_handlers(
        mut model: tentaflow_protocol::processes::ProcessModel,
    ) -> tentaflow_protocol::processes::ProcessModel {
        use tentaflow_protocol::processes::{ProcessErrorDeclaration, ProcessNode};
        model.errors.push(ProcessErrorDeclaration {
            error_id: "ErrorDecl".into(),
            name: "Business rejection".into(),
            error_code: "REJECTED".into(),
        });
        for (id, reference) in [("Exact", Some("ErrorDecl")), ("Any", None)] {
            model.nodes.push(ProcessNode {
                id: id.into(),
                name: format!("Handle {id}"),
                kind: ProcessNodeKind::BoundaryError {
                    attached_to_id: "Service".into(),
                    error_ref: reference.map(str::to_owned),
                    output_mapping: BTreeMap::from([(
                        "business_evidence".into(),
                        "activity_result.evidence".into(),
                    )]),
                },
                repeat: None,
                activity_io: None,
            });
            model.nodes.push(ProcessNode {
                id: format!("Work_{id}"),
                name: format!("Review {id}"),
                kind: ProcessNodeKind::UserTask {
                    assignee_user_id: None,
                    output_mapping: BTreeMap::new(),
                    work: None,
                },
                repeat: None,
                activity_io: None,
            });
            model.sequence_flows.extend([
                edge(&format!("ErrorPath_{id}"), id, &format!("Work_{id}")),
                edge(&format!("ErrorEnd_{id}"), &format!("Work_{id}"), "End_1"),
            ]);
        }
        model
    }

    #[test]
    fn service_claim_without_escalation_keeps_legacy_event_bytes() {
        let fixture = Fixture::new();
        let business = json!({"outcome":"Completed","code":null,"summary":"Unchanged claim",
            "outputs":{},"evidence":[]});
        let flow_id = flow(&fixture.db, &fixture.owner, &business_graph(business));
        let mut model = service_model(&flow_id, ActivityVerification::Human);
        let service = model
            .nodes
            .iter_mut()
            .find(|node| node.id == "Service")
            .unwrap();
        let ProcessNodeKind::ServiceTask {
            result_expression, ..
        } = &mut service.kind
        else {
            panic!("fixture service node changed kind");
        };
        *result_expression = Some("outputs.variables.actual_result".into());
        let started = start_model(&fixture, &model);
        let claimed = repository::claim_job(&fixture.db, "legacy-claim-worker", now_ms())
            .unwrap()
            .unwrap();
        let stored: String = fixture
            .db
            .read()
            .unwrap()
            .query_row(
                "SELECT data_json FROM bpmn_events WHERE instance_id=?1 AND kind='service_claimed'",
                [&started.instance_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            stored,
            format!(
                "{{\"job_id\":\"{}\",\"attempt\":{},\"fence\":{}}}",
                claimed.job.job_id, claimed.job.attempt, claimed.job.fence
            )
        );
    }

    #[tokio::test]
    async fn invalid_contract_and_forged_provenance_cannot_consume_business_error_boundary() {
        for expression in ["{'outcome':'Error'}", "1 / 0"] {
            let fixture = Fixture::new();
            let flow_id = flow(
                &fixture.db,
                &fixture.owner,
                &graph("actual execution", None),
            );
            let mut model = error_handlers(service_model(&flow_id, ActivityVerification::Human));
            if let ProcessNodeKind::ServiceTask {
                result_expression, ..
            } = &mut model.nodes[1].kind
            {
                *result_expression = Some(expression.into());
            }
            let started = start_model(&fixture, &model);
            execute(&fixture, "invalid-contract").await;
            let state =
                repository::runtime_snapshot(&fixture.db, &fixture.owner, &started.instance_id)
                    .unwrap();
            assert_eq!(
                state.jobs[0].result_origin,
                Some(ActivityResultOrigin::Platform)
            );
            assert_eq!(state.instance.status, ProcessInstanceStatus::Incident);
            assert!(state
                .subscriptions
                .iter()
                .all(|sub| sub.status
                    == tentaflow_protocol::processes::ProcessSubscriptionStatus::Open));
            assert!(state.user_tasks.is_empty());
            assert!(repository::list_events(
                &fixture.db,
                &fixture.owner,
                &started.instance_id,
                0,
                200
            )
            .unwrap()
            .0
            .iter()
            .all(|event| event.kind != "business_error_caught"));
        }
        let fixture = Fixture::new();
        let flow_id = flow(
            &fixture.db,
            &fixture.owner,
            &graph("forged origin denied", None),
        );
        let started = start_model(
            &fixture,
            &error_handlers(service_model(&flow_id, ActivityVerification::Human)),
        );
        let claim = repository::claim_job(&fixture.db, "forged-result", now_ms())
            .unwrap()
            .unwrap();
        let result = ObservedActivityResult {
            origin: ActivityResultOrigin::Contract,
            expression_observation: None,
            result: ActivityResult {
                outcome: ActivityOutcome::Error,
                code: Some("REJECTED".into()),
                summary: "Untrusted origin must not route".into(),
                outputs: Value::Null,
                evidence: Vec::new(),
            },
            verification: None,
        };
        assert!(repository::commit_job_dispatch_boundary(&fixture.db, &claim,
            "forged-result", now_ms()).unwrap());
        record_observed_effect(&fixture, &claim, "forged-result", &result);
        let at = now_ms();
        let plan = plan_recorded_result(&fixture, &claim, &result, at).unwrap();
        assert!(repository::accept_job_result(
            &fixture.db,
            &fixture.owner,
            &claim.job.job_id,
            claim.job.attempt,
            claim.job.fence,
            "forged-result",
            &result,
            claim.snapshot.instance.revision,
            repository::ProcessPlanInput::Supplied(&plan),
            at
        )
        .is_err());
        let actual =
            repository::runtime_snapshot(&fixture.db, &fixture.owner, &started.instance_id)
                .unwrap();
        assert_eq!(actual.jobs[0].status, "running");
        assert!(actual.jobs[0].result.is_none());
        assert!(actual
            .subscriptions
            .iter()
            .all(|s| s.status == tentaflow_protocol::processes::ProcessSubscriptionStatus::Open));
    }

}
