// ===== File: processes/external_step.rs - a Service task that calls an external service, also one that gives its result later =====
//
// The call is made like any block. Its outcome comes back through a `Hold`,
// because the step must tell apart what a flow need not: the service refused
// (known), nobody can say whether it took the call (a person decides), or it
// took a job whose result comes later. A step that waits gives its worker slot
// back and stays `running` with a row in `external_waits`; the worker looks at
// those rows (`WaitChecks`), takes the steps whose result is there
// (`claim_answered`) and finishes them (`finish_answered`), also after a restart.

use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use futures::StreamExt;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityOutcome, ActivityResult, ServiceImplementation};

use super::jobs::{
    classify_result, fail_claim, failure, now_ms, observed_result_end, output_limit_result,
    Authorize, ExecutionEnd, ServiceJob,
};
use super::repository::{
    self, ClaimSlots, ClaimedProcessJob, ObservedActivityResult, ProcessActor,
};
use super::runtime::validate_output;
use crate::db::DbPool;
use crate::external_services::waits::{
    self, CallbackToken, Handover, Held, Hold, NewWait, Outcome,
};
use crate::external_services::{soap, ExternalServices, OpenError};
use crate::flow_engine::dispatcher::{DispatchError, FlowDispatcher};
use crate::flow_engine::envelope::FlowExecutionOutcome;
use crate::flow_engine::node_adapters::external_service::{self, Settings};

/// Services asked at once by one pass, and rows one pass looks at.
const CHECKS_AT_ONCE: usize = 8;
const CHECKS_PER_PASS: usize = 64;

/// How often the worker looks at the steps that wait.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// Answered steps read at once: more than the worker can be finishing, because
/// those stay on the list until they are done.
const ANSWERED_PER_LOOK: usize = 64;

/// The step's side of one call, kept for as long as the call runs.
pub(super) struct ExternalStep {
    settings: Settings,
    held: Held,
}

/// Prepares the call before the dispatch boundary: whatever is wrong with the
/// service now is a failure of a step that has done nothing, which can be
/// repeated once an administrator puts it right. `None`: the claim was ended.
pub(super) fn prepare(job: &ServiceJob<'_>, config: &Value) -> Result<Option<ExternalStep>> {
    let ServiceJob {
        pool,
        dispatcher,
        worker_id,
        claimed,
        ..
    } = *job;
    let refuse = |message: String| {
        fail_claim(pool, worker_id, claimed, "BLOCK_UNAVAILABLE", message, None).map(|()| None)
    };
    let settings = match Settings::parse(config) {
        Ok(settings) => settings,
        Err(error) => {
            fail_claim(pool, worker_id, claimed, "INVALID_SERVICE_JOB", error, None)?;
            return Ok(None);
        }
    };
    let org_id = &claimed.actor.org_id;
    let opened = dispatcher
        .external_services()
        .ok_or(OpenError::Unavailable)
        .and_then(|services| {
            let service = services.load(org_id, &settings.service_id)?;
            Ok((services, service))
        });
    let (services, service) = match opened {
        Ok(opened) => opened,
        Err(OpenError::Unavailable) => {
            repository::defer_job(pool, claimed, worker_id, "BLOCK_UNAVAILABLE", now_ms())?;
            return Ok(None);
        }
        Err(error) => return refuse(error.to_string()),
    };
    let mut callback_url = None;
    if settings.waits() {
        let token = settings.waits_for_callback().then(CallbackToken::new);
        if let Some(token) = &token {
            callback_url = services.callback_url(&service, token);
            if callback_url.is_none() {
                return refuse(waits::NO_CALLBACK_ADDRESS.to_string());
            }
        }
        let now_ms = now_ms();
        let limit_ms = i64::try_from(settings.wait_limit().as_millis()).unwrap_or(i64::MAX);
        waits::open_wait(
            pool,
            &NewWait {
                invocation_id: &claimed.invocation_id,
                job_id: &claimed.job.job_id,
                attempt: claimed.job.attempt,
                org_id,
                service_id: &settings.service_id,
                callback_token_hash: token.as_ref().map(|token| token.hash.as_str()),
                deadline_at_ms: now_ms.saturating_add(limit_ms),
            },
            now_ms,
        )?;
    }
    let message_id = settings.calls_operation().then(|| message_id(claimed));
    let hold = Hold::new(callback_url, message_id);
    let held = services.holds.hold(&claimed.request_id, hold);
    Ok(Some(ExternalStep { settings, held }))
}

fn message_id(claimed: &ClaimedProcessJob) -> String {
    soap::step_message_id(&claimed.invocation_id, claimed.job.attempt)
}

impl ExternalStep {
    /// What the dispatched call means for the step.
    pub(super) fn end(
        &self,
        job: &ServiceJob<'_>,
        dispatched: std::result::Result<FlowExecutionOutcome, DispatchError>,
    ) -> ExecutionEnd {
        // A result that was faster than the answer to the call settles it.
        if let Some(result) = self.answered(job) {
            return observed_result_end(result);
        }
        match self.held.hold.take() {
            Some(Handover::Finished(outcome, status)) => {
                observed_result_end(step_result(job, &self.settings, outcome, status))
            }
            Some(Handover::Waiting(plan)) => {
                match waits::begin_waiting(job.pool, &job.claimed.invocation_id, &plan, now_ms()) {
                    Ok(()) => ExecutionEnd::Waits,
                    Err(error) => ExecutionEnd::Failed {
                        code: "SERVICE_ERROR",
                        message: error.to_string(),
                    },
                }
            }
            Some(Handover::Unclear) => ExecutionEnd::Failed {
                code: "SERVICE_TIMEOUT",
                message: "the external service may or may not have taken the call".into(),
            },
            // The block stopped before it called anything.
            None => match dispatched {
                Err(error @ DispatchError::Denied { .. }) => {
                    ExecutionEnd::Revoked(error.to_string())
                }
                Err(error) => observed_result_end(refused_result(error.to_string())),
                Ok(outcome) => observed_result_end(refused_result(
                    outcome
                        .error
                        .unwrap_or_else(|| "the external service was not called".into()),
                )),
            },
        }
    }

    /// The result a callback already brought, for a step that is being stopped.
    pub(super) fn answered(&self, job: &ServiceJob<'_>) -> Option<ObservedActivityResult> {
        recorded(job, &self.settings)
    }
}

/// Whether the step was dispatched earlier and only its result is to be taken.
pub(super) fn is_answered(job: &ServiceJob<'_>) -> Result<bool> {
    let calls_service = matches!(job.implementation,
        ServiceImplementation::Block { node_type, .. } if node_type == external_service::NODE_TYPE);
    Ok(calls_service && waits::outcome_of(job.pool, &job.claimed.invocation_id)?.is_some())
}

fn recorded(job: &ServiceJob<'_>, settings: &Settings) -> Option<ObservedActivityResult> {
    let outcome = waits::outcome_of(job.pool, &job.claimed.invocation_id).and_then(|outcome| {
        outcome
            .map(|outcome| read(job, settings, outcome))
            .transpose()
    });
    match outcome {
        Ok(outcome) => Some(step_result(job, settings, outcome?, None)),
        Err(error) => {
            tracing::warn!(job_id = %job.claimed.job.job_id, "result of an external service could not be read: {error:#}");
            None
        }
    }
}

/// The recorded outcome as the step hands it on: an envelope a SOAP service
/// sent is kept as it came and read only here.
fn read(job: &ServiceJob<'_>, settings: &Settings, outcome: Outcome) -> Result<Outcome> {
    if !settings.calls_operation() {
        return Ok(outcome);
    }
    let services = job
        .dispatcher
        .external_services()
        .ok_or(OpenError::Unavailable)?;
    services.read_late(
        &job.claimed.actor.org_id,
        &settings.service_id,
        settings.soap_operation.trim(),
        &message_id(job.claimed),
        outcome,
    )
}

/// A step whose service has given its result since: finishes it and says so.
pub(super) async fn finish_answered(
    job: &ServiceJob<'_>,
    authorize: Authorize<'_>,
    config: &Value,
) -> Result<bool> {
    let Some(result) = recorded(job, &Settings::parse(config)?) else {
        return Ok(false);
    };
    let invocation_id = &job.claimed.invocation_id;
    // A test or a critic must not judge the same work twice after a restart.
    if job.verification.automatic().is_some() {
        waits::end_wait(job.pool, invocation_id, now_ms())?;
    }
    super::verification::finish_verified(job, authorize, result).await?;
    waits::end_wait(job.pool, invocation_id, now_ms())?;
    Ok(true)
}

fn refused_result(message: String) -> ObservedActivityResult {
    classify_result(
        failure("FLOW_ERROR", message),
        true,
        None,
        &Value::Null,
        &[],
    )
}

fn step_result(
    job: &ServiceJob<'_>,
    settings: &Settings,
    outcome: Outcome,
    status: Option<u16>,
) -> ObservedActivityResult {
    let (payload, failed) = outcome.into_payload(status);
    if let (Some(message), false) = (&failed, settings.error_as_result) {
        return refused_result(message.clone());
    }
    let outputs = json!({
        "payload": payload,
        "variables": job.claimed.job.input.get("variables").cloned().unwrap_or_else(|| json!({})),
        "artifacts": {},
    });
    if let Err(error) = validate_output(&outputs) {
        return output_limit_result(error);
    }
    let result = ActivityResult {
        outcome: ActivityOutcome::Completed,
        code: None,
        summary: match failed {
            None => "The external service gave its result".into(),
            Some(_) => "The external service failed, and the step hands that on".into(),
        },
        outputs,
        evidence: vec![format!("external_service:{}", settings.service_id)],
    };
    classify_result(
        result,
        false,
        job.result_expression,
        job.effective,
        job.repeat_extra,
    )
}

/// The claim of a step whose external service has given its result: the same
/// dispatch under its original worker, with a fresh lease. `None` when the step
/// no longer waits for it.
pub(super) fn reclaim_answered(
    pool: &DbPool,
    job_id: &str,
    now_ms: i64,
) -> Result<Option<ClaimedProcessJob>> {
    let dispatched: Option<(String, String, String, ProcessActor, String, u32, i64)> = {
        let mut conn = pool.write()?;
        let tx = conn.transaction()?;
        let row = tx
            .query_row(
                "SELECT v.invocation_id,v.stable_request_id,j.instance_id,i.org_id,i.initiator_user_id,j.worker_id,j.attempt,j.fence FROM bpmn_jobs j JOIN bpmn_service_invocations v ON v.job_id=j.job_id JOIN bpmn_instances i ON i.instance_id=j.instance_id JOIN external_waits w ON w.invocation_id=v.invocation_id WHERE j.job_id=?1 AND j.status='running' AND v.phase='may_have_executed' AND v.dispatch_evidence='committed_boundary' AND v.dispatch_attempt=j.attempt AND v.dispatch_fence=j.fence AND v.dispatch_worker_id=j.worker_id AND w.state='answered'",
                [job_id],
                |row| {
                    let actor = ProcessActor {
                        org_id: row.get(3)?,
                        user_id: row.get(4)?,
                    };
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        actor,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )
            .optional()?;
        if row.is_some() {
            tx.execute(
                "UPDATE bpmn_jobs SET lease_until_ms=?1,updated_at_ms=?2 WHERE job_id=?3",
                params![now_ms + 30_000, now_ms, job_id],
            )?;
        }
        tx.commit()?;
        row
    };
    let Some((invocation_id, request_id, instance_id, actor, worker_id, attempt, fence)) =
        dispatched
    else {
        return Ok(None);
    };
    let snapshot = match repository::runtime_snapshot(pool, &actor, &instance_id) {
        Ok(snapshot) => snapshot,
        Err(error) if repository::is_authority_denied(&error) => {
            repository::fail_job(
                pool,
                job_id,
                attempt,
                u64::try_from(fence)?,
                &worker_id,
                "SOURCE_ACCESS_REVOKED",
                &error.to_string(),
                now_ms,
                None,
            )?;
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let job = snapshot
        .jobs
        .iter()
        .find(|job| job.job_id == job_id)
        .cloned()
        .context("answered service job disappeared")?;
    Ok(Some(ClaimedProcessJob {
        actor,
        job,
        snapshot,
        invocation_id,
        request_id,
        result_event_id: uuid::Uuid::new_v4().to_string(),
    }))
}

/// The next step whose service has given its result and that nobody is
/// finishing yet.
pub(super) fn claim_answered(
    pool: &DbPool,
    slots: ClaimSlots,
    is_running: &dyn Fn(&str) -> bool,
) -> Option<ClaimedProcessJob> {
    if !slots.general {
        return None;
    }
    let answered = waits::answered_jobs(pool, ANSWERED_PER_LOOK).unwrap_or_else(|error| {
        tracing::error!("results of external services could not be read: {error:#}");
        Vec::new()
    });
    answered
        .iter()
        .filter(|job_id| !is_running(job_id))
        .find_map(|job_id| {
            reclaim_answered(pool, job_id, now_ms()).unwrap_or_else(|error| {
                tracing::error!(
                    job_id,
                    "result of an external service could not be taken: {error:#}"
                );
                None
            })
        })
}

/// The worker's regular look at the steps that wait, one pass at a time.
#[derive(Default)]
pub(super) struct WaitChecks {
    last: Option<tokio::time::Instant>,
    pass: Option<tokio::task::JoinHandle<()>>,
}

impl WaitChecks {
    pub(super) fn tick(&mut self, db: &DbPool, dispatcher: &Weak<FlowDispatcher>) {
        let due = self.last.is_none_or(|last| last.elapsed() >= CHECK_EVERY);
        if !due || self.pass.as_ref().is_some_and(|pass| !pass.is_finished()) {
            return;
        }
        self.last = Some(tokio::time::Instant::now());
        if let Some(services) = dispatcher.upgrade().and_then(|d| d.external_services()) {
            let db = db.clone();
            self.pass = Some(tokio::spawn(
                async move { check_waits(&db, &services).await },
            ));
        }
    }

    /// A question cut short is asked again after the start.
    pub(super) async fn stop(self) {
        if let Some(pass) = self.pass {
            pass.abort();
            let _ = pass.await;
        }
    }
}

/// Asks the services whose results are due and closes the waits nobody needs.
pub(super) async fn check_waits(db: &DbPool, services: &Arc<ExternalServices>) {
    let now_ms = now_ms();
    if let Err(error) = waits::end_orphans(db, now_ms) {
        tracing::error!("closing finished waits for external services failed: {error:#}");
    }
    let due = match waits::due(db, now_ms, CHECKS_PER_PASS) {
        Ok(due) => due,
        Err(error) => {
            tracing::error!("waits for external services could not be read: {error:#}");
            return;
        }
    };
    futures::stream::iter(due)
        .for_each_concurrent(CHECKS_AT_ONCE, |wait| async move {
            if let Err(error) = waits::check_due(services, wait, now_ms).await {
                tracing::error!("result of an external service could not be recorded: {error:#}");
            }
        })
        .await;
}
