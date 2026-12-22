// ============ File: manual_proof_tests.rs - Manual acknowledgment provenance and rollback tests ============

use super::call_tests::transition_rows;
use super::manual_tests::{manual_entry, manual_model, start_manual};
use super::repository;
use super::runtime::{self, test_support::*};
use serde_json::json;
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessUserTaskKind};
use uuid::Uuid;

fn assert_forged_acknowledgments_roll_back(terminate: bool) {
    let fixture = Fixture::new();
    let model = manual_model(None, terminate);
    let (instance_id, _, _) = start_manual(&fixture, &model);
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner, &instance_id).unwrap();
    let task = snapshot.user_tasks.iter().find(|task| task.kind == ProcessUserTaskKind::Manual).unwrap();
    let command = stamp("manual-proof");
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = runtime::plan_manual_acknowledgment(&snapshot, &task.user_task_id,
        &fixture.owner.user_id, at_ms,
        manual_entry(&snapshot, &task.user_task_id, &command), None).unwrap();
    let ack_index = plan.events.iter().position(|event|
        event.kind == "manual_task_acknowledged").unwrap();
    let actual_token = task.token_id.as_ref().unwrap();
    for variant in 0..8 {
        let mut forged = plan.clone();
        match variant {
            0 => forged.events[ack_index].data["user_task_id"] = json!(Uuid::new_v4().to_string()),
            1 => forged.events[ack_index].data["acknowledged_by_user_id"] = json!(fixture.participant.user_id),
            2 => forged.events[ack_index].scope_id = Uuid::new_v4().to_string(),
            3 => forged.events[ack_index].node_id = Some("Start_1".into()),
            4 => forged.events.push(forged.events[ack_index].clone()),
            5 => forged.complete_user_task_ids.push(task.user_task_id.clone()),
            6 => forged.consume_token_ids.retain(|id| id != actual_token),
            7 => {
                let successor = forged.create_tokens.iter_mut().find(|token|
                    token.node_id == "End_1").unwrap();
                successor.node_id = "Manual".into();
            }
            _ => unreachable!(),
        }
        let before = transition_rows(&fixture);
        let error = repository::acknowledge_manual_task(&fixture.db, &fixture.owner,
            &command, &instance_id, &task.user_task_id, snapshot.instance.revision,
            repository::ProcessPlanInput::Supplied(&forged), at_ms).unwrap_err();
        assert!(!format!("{error:#}").is_empty());
        assert_eq!(transition_rows(&fixture), before,
            "manual forgery {variant} changed durable rows");
    }
    let committed = repository::acknowledge_manual_task(&fixture.db, &fixture.owner,
        &command, &instance_id, &task.user_task_id, snapshot.instance.revision,
        repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
    assert_eq!(committed.instance.status, ProcessInstanceStatus::Completed);
    let reopened = repository::get_instance(&fixture.db, &fixture.owner, &instance_id, None).unwrap();
    assert_eq!(reopened.status, ProcessInstanceStatus::Completed);
    let before_replay = transition_rows(&fixture);
    repository::acknowledge_manual_task(&fixture.db, &fixture.owner,
        &command, &instance_id, &task.user_task_id, snapshot.instance.revision,
        repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
    assert_eq!(transition_rows(&fixture), before_replay);
}

#[test]
fn ordinary_manual_acknowledgment_rejects_forged_facts_with_full_rollback() {
    assert_forged_acknowledgments_roll_back(false);
}

