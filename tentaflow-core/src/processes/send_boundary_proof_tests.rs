// ============ File: send_boundary_proof_tests.rs - Factual pending Send action and outbox proofs ============

use super::messages::test_support::start_version;
use super::repository::{self, AcceptedInputRef, ProcessPlanInput, RuntimePlan};
use super::runtime::{
    self,
    test_support::{publish_model, Fixture},
};
use uuid::Uuid;

fn pending_send_plan(fixture: &Fixture, instance_id: &str, at_ms: i64) -> (String, RuntimePlan) {
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner, instance_id).unwrap();
    let waiting = snapshot
        .tokens
        .iter()
        .find(|token| token.node_id == "Send_1" && token.status == "waiting")
        .unwrap();
    let events = repository::list_events(&fixture.db, &fixture.owner, instance_id, 0, 200)
        .unwrap()
        .0;
    let pending = events
        .iter()
        .find(|event| event.kind == "send_task_pending")
        .unwrap();
    let input = AcceptedInputRef::SendAdmission {
        instance_id: instance_id.into(),
        scope_id: waiting.scope_id.clone(),
        node_id: waiting.node_id.clone(),
        pending_token_id: waiting.token_id.clone(),
        pending_event_id: pending.event_id.clone(),
        expected_instance_revision: snapshot.instance.revision,
    };
    let plan = runtime::plan_send_admission(
        &snapshot,
        &waiting.token_id,
        &pending.event_id,
        at_ms,
        input,
        None,
        None,
    )
    .unwrap();
    (waiting.token_id.clone(), plan)
}

#[test]
fn pending_send_rejects_forged_outbox_source_and_boundary_closure_before_canonical_commit() {
    let fixture = Fixture::new();
    let target = publish_model(&fixture, &super::send_receive_tests::receive_model());
    let receiver = start_version(&fixture, &target);
    let source = publish_model(
        &fixture,
        &super::send_boundary_tests::timer_bound_send_model(
            &target.definition_id,
            &receiver.instance_id,
        ),
    );
    let sender = start_version(&fixture, &source);
    let at_ms = chrono::Utc::now().timestamp_millis();
    let (waiting_id, plan) = pending_send_plan(&fixture, &sender.instance_id, at_ms);
    let admitted = plan
        .events
        .iter()
        .position(|event| event.kind == "send_task_admitted")
        .unwrap();
    assert_eq!(plan.create_messages.len(), 1);
    assert_eq!(plan.timer_updates.len(), 1);
    let mut cases: Vec<(&str, RuntimePlan)> = Vec::new();
    let mut wrong_payload = plan.clone();
    wrong_payload.create_messages[0].message.payload = serde_json::json!({"value": 43});
    cases.push(("changed observed payload", wrong_payload));
    let mut wrong_source = plan.clone();
    wrong_source.create_messages[0].source_activation_id = Uuid::new_v4().to_string();
    cases.push(("unrelated activation", wrong_source));
    let mut wrong_index = plan.clone();
    wrong_index.create_messages[0].source_event_index += 1;
    cases.push(("wrong admission index", wrong_index));
    let mut missing_action = plan.clone();
    missing_action.event_sources.remove(&admitted);
    cases.push(("missing action source", missing_action));
    let mut wrong_event = plan.clone();
    wrong_event.events[admitted].data["message_id"] = serde_json::json!(Uuid::new_v4().to_string());
    cases.push(("changed event message identity", wrong_event));
    let mut missing_outbox = plan.clone();
    missing_outbox.create_messages.clear();
    cases.push(("omitted outbox admission", missing_outbox));
    let mut missing_disarm = plan.clone();
    missing_disarm.timer_updates.clear();
    cases.push(("missing boundary disarm", missing_disarm));
    let mut duplicate_successor = plan.clone();
    duplicate_successor
        .create_tokens
        .push(plan.create_tokens.last().unwrap().clone());
    cases.push(("duplicate successor", duplicate_successor));
    let before = super::signal_proof_tests::all_transition_rows(&fixture);
    for (case, forged) in cases {
        let rejected = repository::admit_pending_send(
            &fixture.db,
            &waiting_id,
            at_ms,
            ProcessPlanInput::Supplied(&forged),
        )
        .unwrap_err();
        assert!(
            !format!("{rejected:#}").is_empty(),
            "{case} lacked a rejection reason"
        );
        assert_eq!(
            super::signal_proof_tests::all_transition_rows(&fixture),
            before,
            "{case} changed durable process rows"
        );
    }
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let actual = repository::admit_pending_send(
        &reopened,
        &waiting_id,
        at_ms,
        ProcessPlanInput::Supplied(&plan),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        actual.instance.status,
        tentaflow_protocol::processes::ProcessInstanceStatus::Completed
    );
    assert!(repository::admit_pending_send(
        &reopened,
        &waiting_id,
        at_ms,
        ProcessPlanInput::Supplied(&plan)
    )
    .unwrap()
    .is_none());
}

