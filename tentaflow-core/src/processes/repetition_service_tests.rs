// ============ File: repetition_service_tests.rs - file-backed repeated Service claim and verification regressions ============

use serde_json::json;
use tentaflow_protocol::processes::{ActivityOutcome, ActivityResult, ActivityVerification, ProcessInstanceStatus, ProcessMultiInstanceInput, ProcessMultiInstanceMode, ProcessNodeKind, ProcessRepeatSpec, ProcessRepetitionGroupMode, ProcessRepetitionOccurrenceStatus};

use super::jobs;
use super::repository::{self, ActivityResultOrigin, ClaimedProcessJob, ExpressionObservation, ObservedActivityResult};
use super::runtime::{self, test_support::{flow, plan_recorded_result, service_model, start_model, Fixture}};
use crate::flow_engine::dispatcher::PinnedFlowSnapshot;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue};
use crate::flow_engine::expr::flow_value_to_json;

pub(super) fn repeated_service_model(
    flow_id: &str,
    verification: ActivityVerification,
) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = service_model(flow_id, verification);
    model.variables.insert("items".into(), json!([{"case":"A"},{"case":"B"}]));
    model.variables.insert("results".into(), json!([]));
    let service = model.nodes.iter_mut().find(|node| node.id == "Service").unwrap();
    service.repeat = Some(ProcessRepeatSpec::MultiInstance {
        mode: ProcessMultiInstanceMode::Sequential,
        input: ProcessMultiInstanceInput::CollectionExpression {
            expression: "vars.items".into(),
        },
        output_collection_variable: "results".into(),
    });
    model
}

pub(super) async fn observed_flow_result(fixture: &Fixture, claim: &ClaimedProcessJob) -> ObservedActivityResult {
    let observed = original_flow_result(fixture, claim).await;
    let worker = claim.job.worker_id.as_deref().expect("claimed Service worker");
    assert_eq!(repository::record_job_observation(&fixture.db, claim, worker,
        &observed, chrono::Utc::now().timestamp_millis()).unwrap(),
        repository::JobObservationState::Observed);
    observed
}

pub(super) async fn original_flow_result(fixture: &Fixture, claim: &ClaimedProcessJob) -> ObservedActivityResult {
    let node = repository::scope_node(&claim.snapshot.model,
        &claim.snapshot.instance.process_id, &claim.snapshot.scopes,
        &claim.job.instance_id, &claim.job.scope_id, &claim.job.node_id).unwrap();
    let ProcessNodeKind::ServiceTask { flow_id, result_expression, .. } = &node.kind else {
        panic!("claimed job is not a ServiceTask");
    };
    let source = claim.snapshot.service_snapshots.iter().find(|source|
        source.info.node_id == node.id && source.info.flow_id == *flow_id)
        .expect("exact pinned Service graph");
    let pinned = PinnedFlowSnapshot {
        flow_id: source.info.flow_id.clone(),
        source_version: source.info.source_version,
        graph_json: source.graph_json.clone(),
        graph_sha256: source.info.graph_sha256.clone(),
    };
    let mut meta = fixture.dispatcher().authorize_process_flow(
        &pinned.flow_id, &claim.actor.user_id, &claim.actor.org_id,
    ).unwrap();
    let worker = claim.job.worker_id.as_deref().expect("claimed Service worker");
    assert!(repository::commit_job_dispatch_boundary(&fixture.db, claim, worker,
        chrono::Utc::now().timestamp_millis()).unwrap());
    meta.request_id = claim.request_id.clone();
    meta.correlation_id = Some(claim.job.instance_id.clone());
    let mut envelope = FlowEnvelope::empty();
    envelope.payload = FlowValue::Json(claim.job.input["payload"].clone());
    envelope.variables = claim.job.input["variables"].as_object().unwrap().iter()
        .map(|(key, value)| (key.clone(), FlowValue::Json(value.clone()))).collect();
    let executed = fixture.dispatcher().dispatch_pinned_flow(&pinned, envelope, meta).await.unwrap();
    assert!(executed.error.is_none(), "pinned Flow failed: {:?}", executed.error.as_deref());
    let outputs = json!({
        "payload": flow_value_to_json(&executed.final_envelope.payload),
        "variables": executed.final_envelope.variables.iter()
            .map(|(key, value)| (key.clone(), flow_value_to_json(value)))
            .collect::<std::collections::BTreeMap<_, _>>(),
        "artifacts": executed.final_envelope.artifacts.iter()
            .map(|(key, value)| (key.clone(), flow_value_to_json(value)))
            .collect::<std::collections::BTreeMap<_, _>>(),
    });
    if let Some(expression) = result_expression {
        let occurrence = claim.snapshot.repetition_occurrences.iter()
            .find(|row| row.job_id.as_deref() == Some(claim.job.job_id.as_str()));
        let (variables, extra) = if let Some(occurrence) = occurrence {
            let group = claim.snapshot.repetition_groups.iter()
                .find(|row| row.group_id == occurrence.group_id).unwrap();
            let variables = if group.mode == ProcessRepetitionGroupMode::StructuredLoop {
                occurrence.input_variables.clone()
            } else {
                group.entry_variables.clone()
            };
            (variables, vec![("repeat".to_owned(), json!({
                "group_id":group.group_id,"index":occurrence.ordinal,"item":occurrence.item
            }))])
        } else {
            (repository::effective_scope_variables(&claim.snapshot.scopes,
                &claim.snapshot.scope_variables, &claim.job.instance_id,
                &claim.snapshot.instance.variables, &claim.job.scope_id).unwrap(), Vec::new())
        };
        let result = jobs::parse_contract_result(runtime::evaluate(
            expression, &variables, &outputs, &extra).unwrap()).unwrap();
        let observed = ObservedActivityResult {
            result,
            origin: ActivityResultOrigin::Contract,
            expression_observation: Some(ExpressionObservation {
                normalized_outputs: outputs,
                evaluation_variables: variables,
            }),
            verification: None,
        };
        return observed;
    }
    let observed = ObservedActivityResult {
        result: ActivityResult {
            outcome: ActivityOutcome::Completed,
            code: None,
            summary: "The pinned flow returned an activity result".into(),
            outputs,
            evidence: vec![format!("flow_execution_latency_ms:{}", executed.total_latency_ms)],
        },
        origin: ActivityResultOrigin::Envelope,
        expression_observation: None,
        verification: None,
    };
    observed
}

fn history(fixture: &Fixture, instance_id: &str) -> Vec<tentaflow_protocol::processes::ProcessEvent> {
    repository::list_events(&fixture.db, &fixture.owner, instance_id, 0, 200).unwrap().0
}

#[tokio::test]
async fn repeated_result_that_nothing_catches_commits_its_incident_and_refuses_forged_plans() {
    // (result, verification, status the ordinal keeps, incident code)
    let cases = [
        (json!({"outcome":"Error","code":"CODE_B","summary":"business failure","outputs":{},"evidence":[]}),
            ActivityVerification::Human, ProcessRepetitionOccurrenceStatus::AcceptedBlocked, "CODE_B"),
        (json!({"outcome":"Error","code":null,"summary":"no code","outputs":{},"evidence":[]}),
            ActivityVerification::Human, ProcessRepetitionOccurrenceStatus::AcceptedBlocked, "SERVICE_ERROR"),
        (json!({"outcome":"Cancelled","code":"STOPPED","summary":"stopped by rule","outputs":{},"evidence":[]}),
            ActivityVerification::Human, ProcessRepetitionOccurrenceStatus::AcceptedBlocked, "STOPPED"),
        (json!({"outcome":"Completed","code":null,"summary":"fine","outputs":{},"evidence":[]}),
            ActivityVerification::Condition { expression: "false".into() },
            ProcessRepetitionOccurrenceStatus::AcceptedBlocked, "VERIFICATION_FAILED"),
        (json!({"outcome":"Completed","code":null,"summary":"fine","outputs":{},"evidence":[]}),
            ActivityVerification::Condition { expression: "outputs.missing.deeper".into() },
            ProcessRepetitionOccurrenceStatus::AcceptedBlocked, "EXPRESSION_ERROR"),
    ];
    for (result, verification, status, code) in cases {
        let fixture = Fixture::new();
        let graph = json!({"nodes":[{"id":"trigger","type":"trigger","config":{
            "output_mapping":{"actual_result":result.to_string()}}},
            {"id":"output","type":"output","config":{}}],
            "edges":[{"from":"trigger","to":"output","from_port":"text","to_port":"text"}],
            "variables":[{"name":"actual_result","type":"json"}]}).to_string();
        let flow_id = flow(&fixture.db, &fixture.owner, &graph);
        let mut model = repeated_service_model(&flow_id, verification);
        let service = model.nodes.iter_mut().find(|node| node.id == "Service").unwrap();
        let ProcessNodeKind::ServiceTask { result_expression, .. } = &mut service.kind
            else { panic!("fixture Service node changed kind") };
        *result_expression = Some("outputs.variables.actual_result".into());
        let started = start_model(&fixture, &model);
        let worker = "unaccepted-repeat-worker";
        let claim = repository::claim_job(&fixture.db, worker,
            chrono::Utc::now().timestamp_millis()).unwrap().unwrap();
        let observed = observed_flow_result(&fixture, &claim).await;
        let at = chrono::Utc::now().timestamp_millis();
        let plan = plan_recorded_result(&fixture, &claim, &observed, at).unwrap();
        let incident = plan.add_incidents.iter().find(|incident| incident.code == code)
            .unwrap_or_else(|| panic!("{code}: the plan raises the incident"));
        assert_eq!(plan.repetition_groups[0].terminal_incident_id.as_deref(),
            Some(incident.incident_id.as_str()), "{code}: the group names its incident");

        let before = super::call_tests::transition_rows(&fixture);
        let accept = |plan: &repository::RuntimePlan| repository::accept_job_result(&fixture.db,
            &fixture.owner, &claim.job.job_id, claim.job.attempt, claim.job.fence, worker,
            &observed, claim.snapshot.instance.revision,
            repository::ProcessPlanInput::Supplied(plan), at);
        let mut unnamed = plan.clone();
        unnamed.repetition_groups[0].terminal_incident_id = None;
        assert!(accept(&unnamed).is_err(), "{code}: a group without its incident is refused");
        let mut foreign = plan.clone();
        foreign.repetition_groups[0].terminal_incident_id = Some(uuid::Uuid::new_v4().to_string());
        assert!(accept(&foreign).is_err(), "{code}: a group naming an unknown incident is refused");
        let mut renamed = plan.clone();
        renamed.add_incidents[0].code = "FORGED".into();
        assert!(accept(&renamed).is_err(), "{code}: an incident that is not the result's is refused");
        let mut retryable = plan.clone();
        retryable.add_incidents[0].can_retry = true;
        assert!(accept(&retryable).is_err(), "{code}: a retryable incident is refused");
        assert_eq!(super::call_tests::transition_rows(&fixture), before,
            "{code}: a refused plan leaves no trace");

        accept(&plan).unwrap();
        let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner,
            &started.instance_id).unwrap();
        assert_eq!(snapshot.instance.status, ProcessInstanceStatus::Incident, "{code}");
        assert_eq!(snapshot.incidents.iter().map(|row| row.code.as_str()).collect::<Vec<_>>(), [code]);
        assert_eq!(snapshot.incidents[0].job_id.as_deref(), Some(claim.job.job_id.as_str()));
        assert_eq!(snapshot.repetition_groups[0].terminal_incident_id.as_deref(),
            Some(snapshot.incidents[0].incident_id.as_str()), "{code}");
        assert_eq!(snapshot.repetition_occurrences[0].status, status, "{code}");
        assert_eq!(snapshot.jobs[0].status, match observed.result.outcome {
            ActivityOutcome::Error => "error",
            ActivityOutcome::Cancelled => "cancelled",
            _ => "completed",
        }, "{code}: the result was accepted, not left observed");
        assert_eq!(snapshot.jobs[0].result.as_ref(), Some(&observed.result), "{code}");
        assert!(history(&fixture, &started.instance_id).iter()
            .all(|event| event.kind != "repetition_group_blocked"), "{code}: no aggregate was attempted");
    }
}
