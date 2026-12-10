// ============ File: manual_tests.rs - File-backed ManualTask acknowledgment behavior ============

use super::call_tests::transition_rows;
use super::repository::{self, AcceptedInputRef};
use super::runtime::{self, test_support::*};
use serde_json::json;
use tentaflow_protocol::processes::{ProcessModel, ProcessNode, ProcessNodeKind, ProcessUserTaskKind};
use uuid::Uuid;

pub(super) fn manual_model(assignee_user_id: Option<String>, terminate: bool) -> ProcessModel {
    let mut model = super::model::starter_model();
    model.nodes.insert(1, ProcessNode { id: "Manual".into(), name: "Inspect the physical item".into(),
        kind: ProcessNodeKind::ManualTask { assignee_user_id,
            instructions: "Inspect the physical item and acknowledge that the work is done.".into() },
        repeat: None, activity_io: None,});
    if terminate { model.nodes[2].kind = ProcessNodeKind::TerminateEnd; }
    model.sequence_flows = vec![edge("ToManual", "Start_1", "Manual"),
        edge("FromManual", "Manual", "End_1")];
    model
}

pub(super) fn start_manual(fixture: &Fixture, model: &ProcessModel,
) -> (String, tentaflow_protocol::processes::ProcessVersion, repository::CommandStamp) {
    let version = publish_model(fixture, model);
    let instance_id = Uuid::new_v4().to_string();
    let command = stamp("manual-start");
    let vars = serde_json::to_value(&model.variables).unwrap();
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = runtime::plan_start(&version.model, &version.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&version.model), &instance_id, &fixture.owner,
        &version.definition_id, version.version, vars.clone(), runtime::StartCause::Manual,
        at_ms, manual_input(&command), None).unwrap();
    assert_eq!(plan.events.iter().filter(|event| event.kind == "manual_task_opened").count(), 1);
    assert!(!plan.events.iter().any(|event| event.kind == "user_task_opened"));
    repository::start_instance(&fixture.db, &fixture.owner, &command, &instance_id,
        &version.definition_id, version.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
    (instance_id, version, command)
}

pub(super) fn manual_entry(snapshot: &repository::RuntimeSnapshot, task_id: &str,
    command: &repository::CommandStamp) -> AcceptedInputRef {
    let task = snapshot.user_tasks.iter().find(|task| task.user_task_id == task_id).unwrap();
    AcceptedInputRef::ManualAcknowledgment { task_id: task_id.into(),
        expected_task_revision: task.revision,
        expected_instance_revision: snapshot.instance.revision,
        command_id: command.command_id.clone(), request_hash: command.request_hash.clone() }
}

#[test]
fn manual_acknowledgment_requires_its_assignee_and_distinct_command() {
    let fixture = Fixture::new();
    let model = manual_model(Some(fixture.participant.user_id.clone()), false);
    let (instance_id, _, _) = start_manual(&fixture, &model);
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.participant, &instance_id).unwrap();
    let task = snapshot.user_tasks.iter().find(|task| task.kind == ProcessUserTaskKind::Manual).unwrap();
    let command = stamp("manual-auth");
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = runtime::plan_manual_acknowledgment(&snapshot, &task.user_task_id,
        &fixture.participant.user_id, at_ms,
        manual_entry(&snapshot, &task.user_task_id, &command), None).unwrap();
    let before = transition_rows(&fixture);
    assert!(repository::acknowledge_manual_task(&fixture.db, &fixture.owner,
        &command, &instance_id, &task.user_task_id, snapshot.instance.revision,
        repository::ProcessPlanInput::Supplied(&plan), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    assert!(runtime::plan_user_completion(&snapshot, &task.user_task_id, &json!({}),
        None, at_ms, human_input(&snapshot, &task.user_task_id, &command), None).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut stale = plan.clone();
    stale.events.iter_mut().find(|event| event.kind == "manual_task_acknowledged")
        .unwrap().data["acknowledged_by_user_id"] = json!(fixture.owner.user_id);
    assert!(repository::acknowledge_manual_task(&fixture.db, &fixture.participant,
        &command, &instance_id, &task.user_task_id, snapshot.instance.revision,
        repository::ProcessPlanInput::Supplied(&stale), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
}

