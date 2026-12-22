// ============ File: repetition_loop_tests.rs - file-backed collection and structured-loop regressions ============

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessNodeKind, ProcessRepeatSpec, ProcessRepetitionGroupStatus, ProcessUserTask, ProcessUserTaskStatus};

use super::repetition_tests::sequential_human_model;
use super::repository;
use super::runtime::{self, test_support::{human_input, stamp, start_model, Fixture}};

fn loop_model(owner: &str, condition: &str, test_before: bool, max_iterations: u8,
    mapping: &str) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = sequential_human_model(owner, 0);
    model.variables.insert("step".into(), json!(0));
    let node = model.nodes.iter_mut().find(|node| node.id == "RepeatedWork").unwrap();
    node.repeat = Some(ProcessRepeatSpec::StructuredLoop {
        condition: condition.into(), test_before, max_iterations,
        output_collection_variable: "results".into(),
    });
    let ProcessNodeKind::UserTask { output_mapping, .. } = &mut node.kind else {
        panic!("fixture activity is not a UserTask")
    };
    output_mapping.insert("step".into(), mapping.into());
    model
}

fn open_ordinal<'a>(snapshot: &'a repository::RuntimeSnapshot, ordinal: u32)
    -> (&'a repository::RepetitionOccurrence, &'a ProcessUserTask) {
    let occurrence = snapshot.repetition_occurrences.iter()
        .find(|row| row.ordinal == ordinal).expect("factual occurrence");
    let task = snapshot.user_tasks.iter().find(|task|
        task.user_task_id == *occurrence.user_task_id.as_ref().expect("factual Work task")
            && task.status == ProcessUserTaskStatus::Open).expect("open ordinal task");
    (occurrence, task)
}

fn complete_work(fixture: &Fixture, instance_id: &str, ordinal: u32, outputs: &Value) {
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner, instance_id).unwrap();
    let (_, task) = open_ordinal(&snapshot, ordinal);
    let command = stamp("complete actual repeated Work item");
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = runtime::plan_user_completion(&snapshot, &task.user_task_id, outputs,
        None, at_ms, human_input(&snapshot, &task.user_task_id, &command), None).unwrap();
    repository::complete_user_task(&fixture.db, &fixture.owner, &command,
        instance_id, &task.user_task_id, snapshot.instance.revision,
        outputs, None, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let persisted = repository::runtime_snapshot(&reopened, &fixture.owner, instance_id).unwrap();
    assert_eq!(persisted.repetition_groups[0].completed_count, ordinal + 1);
    let before_replay = super::call_tests::transition_rows(fixture);
    let replay = repository::complete_user_task(&reopened, &fixture.owner, &command,
        instance_id, &task.user_task_id, snapshot.instance.revision,
        outputs, None, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
    assert_eq!(replay.instance.revision, persisted.instance.revision);
    assert_eq!(super::call_tests::transition_rows(fixture), before_replay);
}

#[test]
fn structured_loop_reaches_its_normal_thirty_two_iteration_ceiling() {
    let fixture = Fixture::new();
    let model = loop_model(&fixture.owner.user_id, "true", false, 32,
        "outputs.next_step");
    let started = start_model(&fixture, &model);
    for ordinal in 0_u32..32 {
        complete_work(&fixture, &started.instance_id, ordinal,
            &json!({"next_step":ordinal + 1}));
    }
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let snapshot = repository::runtime_snapshot(&reopened, &fixture.owner,
        &started.instance_id).unwrap();
    assert_eq!(snapshot.instance.status, ProcessInstanceStatus::Completed);
    assert_eq!(snapshot.repetition_groups[0].status, ProcessRepetitionGroupStatus::Completed);
    assert_eq!(snapshot.repetition_groups[0].completed_count, 32);
    assert_eq!(snapshot.repetition_groups[0].total_count, Some(32));
    assert_eq!(snapshot.repetition_occurrences.len(), 32);
    assert_eq!(snapshot.instance.variables["results"].as_array().unwrap().len(), 32);
    assert!(snapshot.instance.incidents.is_empty());
}

