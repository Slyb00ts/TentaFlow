// ============ File: repetition_tests.rs - file-backed repeated activity state and writer regressions ============

use serde_json::json;
use uuid::Uuid;
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessMultiInstanceInput, ProcessMultiInstanceMode, ProcessNode, ProcessNodeKind, ProcessRepeatSpec, ProcessUserTaskStatus};

use super::model::starter_model;
use super::repository;
use super::runtime::{self,
    test_support::{edge, human_input,
        stamp, start_model, Fixture}};

pub(super) fn sequential_human_model(owner: &str, count: u8) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = starter_model();
    model.variables.insert("results".into(), json!([]));
    model.nodes.insert(1, ProcessNode {
        id: "RepeatedWork".into(),
        name: "Review every item".into(),
        kind: ProcessNodeKind::UserTask {
            assignee_user_id: Some(owner.into()),
            output_mapping: Default::default(),
            work: None,
        },
        repeat: Some(ProcessRepeatSpec::MultiInstance {
            mode: ProcessMultiInstanceMode::Sequential,
            input: ProcessMultiInstanceInput::Cardinality { count },
            output_collection_variable: "results".into(),
        }),
        activity_io: None,
    });
    model.sequence_flows = vec![
        edge("EnterRepeatedWork", "Start_1", "RepeatedWork"),
        edge("LeaveRepeatedWork", "RepeatedWork", "End_1"),
    ];
    model
}

#[test]
fn sequential_human_ordinals_commit_once_and_forged_item_rolls_back_all_transition_tables() {
    let fixture = Fixture::new();
    assert!(fixture.directory.path().join("processes.db").is_file());
    let model = sequential_human_model(&fixture.owner.user_id, 3);
    let started = start_model(&fixture, &model);
    assert_eq!(started.status, ProcessInstanceStatus::Waiting);
    for ordinal in 0_u32..3 {
        let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner,
            &started.instance_id).unwrap();
        let task = snapshot.user_tasks.iter().find(|task|
            task.node_id == "RepeatedWork" && task.status == ProcessUserTaskStatus::Open).unwrap();
        let outputs = json!({"answer":ordinal});
        let command = stamp("accept the actual repeated Work ordinal");
        let at_ms = chrono::Utc::now().timestamp_millis();
        let plan = runtime::plan_user_completion(&snapshot, &task.user_task_id, &outputs,
            None, at_ms, human_input(&snapshot, &task.user_task_id, &command), None).unwrap();
        if ordinal == 0 {
            let before = super::call_tests::transition_rows(&fixture);
            let completed = plan.events.iter().find(|event|
                event.kind == "repetition_occurrence_completed").unwrap().clone();
            for (fabricated, expected) in [
                (completed.clone(), "completed occurrence lacks one source-linked aggregate fact"),
                (super::repository::PlannedEvent {
                    kind: "repetition_unknown".into(), ..completed.clone()
                }, "repetition history differs"),
            ] {
                let mut forged = plan.clone();
                forged.events.push(fabricated);
                let error = repository::complete_user_task(&fixture.db, &fixture.owner, &command,
                    &started.instance_id, &task.user_task_id, snapshot.instance.revision,
                    &outputs, None, repository::ProcessPlanInput::Supplied(&forged), at_ms).unwrap_err();
                let message = format!("{error:#}");
                assert!(message.contains(expected), "{message}");
                assert_eq!(super::call_tests::transition_rows(&fixture), before);
            }
            let source_index = plan.events.iter().position(|event|
                event.kind == "user_task_completed").unwrap();
            let completed_index = plan.events.iter().position(|event|
                event.kind == "repetition_occurrence_completed").unwrap();
            assert!(source_index < completed_index);
            let remap = |index: usize| {
                if index == source_index { completed_index }
                else if index == completed_index { source_index }
                else { index }
            };
            let mut reordered = plan.clone();
            reordered.events.swap(source_index, completed_index);
            reordered.event_ids = plan.event_ids.iter().map(|(index, id)|
                (remap(*index), id.clone())).collect();
            reordered.event_sources = plan.event_sources.iter().map(|(index, source)|
                (remap(*index), source.clone())).collect();
            let error = repository::complete_user_task(&fixture.db, &fixture.owner, &command,
                &started.instance_id, &task.user_task_id, snapshot.instance.revision,
                &outputs, None, repository::ProcessPlanInput::Supplied(&reordered), at_ms).unwrap_err();
            assert!(format!("{error:#}").contains("repetition completion precedes its accepted source"));
            assert_eq!(super::call_tests::transition_rows(&fixture), before);
            let mut foreign_source = plan.clone();
            foreign_source.repetition_occurrences.iter_mut()
                .find(|row| row.ordinal == ordinal).unwrap().accepted_source_event_id =
                Some(Uuid::new_v4().to_string());
            assert!(repository::complete_user_task(&fixture.db, &fixture.owner, &command,
                &started.instance_id, &task.user_task_id, snapshot.instance.revision,
                &outputs, None, repository::ProcessPlanInput::Supplied(&foreign_source), at_ms).is_err());
            assert_eq!(super::call_tests::transition_rows(&fixture), before);
            let mut extra_closure = plan.clone();
            extra_closure.cancel_scope_roots.push(started.instance_id.clone());
            assert!(repository::complete_user_task(&fixture.db, &fixture.owner, &command,
                &started.instance_id, &task.user_task_id, snapshot.instance.revision,
                &outputs, None, repository::ProcessPlanInput::Supplied(&extra_closure), at_ms).is_err());
            assert_eq!(super::call_tests::transition_rows(&fixture), before);
        }
        if ordinal < 2 {
            let before = super::call_tests::transition_rows(&fixture);
            assert_eq!(before.len(), 21);
            let mut forged = plan.clone();
            let next = forged.repetition_occurrences.iter_mut()
                .find(|row| row.ordinal == ordinal + 1).unwrap();
            next.item = json!("foreign item");
            let error = repository::complete_user_task(&fixture.db, &fixture.owner, &command,
                &started.instance_id, &task.user_task_id, snapshot.instance.revision,
                &outputs, None, repository::ProcessPlanInput::Supplied(&forged), at_ms).unwrap_err();
            assert!(format!("{error:#}").contains("repetition item"));
            assert_eq!(super::call_tests::transition_rows(&fixture), before);
        }
        repository::complete_user_task(&fixture.db, &fixture.owner, &command,
            &started.instance_id, &task.user_task_id, snapshot.instance.revision,
            &outputs, None, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
        let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
        let persisted = repository::runtime_snapshot(&reopened, &fixture.owner,
            &started.instance_id).unwrap();
        assert_eq!(persisted.repetition_groups.len(), 1);
        assert_eq!(persisted.repetition_groups[0].completed_count, ordinal + 1);
    }
    let final_state = repository::get_instance(&fixture.db, &fixture.owner,
        &started.instance_id, None).unwrap();
    assert_eq!(final_state.status, ProcessInstanceStatus::Completed);
    assert_eq!(final_state.variables["results"], json!([
        {"answer":0},{"answer":1},{"answer":2}
    ]));
}

#[test]
fn active_occurrence_limit_latches_once_and_closes_every_parallel_wait() {
    let fixture = Fixture::new();
    let mut model = starter_model();
    model.nodes = vec![
        ProcessNode { id:"Start_1".into(), name:"Start".into(), kind:ProcessNodeKind::Start, repeat:None ,  activity_io: None,},
        ProcessNode { id:"Fanout".into(), name:"Fan out".into(), kind:ProcessNodeKind::ParallelGateway, repeat:None ,  activity_io: None,},
    ];
    model.sequence_flows = vec![edge("EnterFanout", "Start_1", "Fanout")];
    for index in 0..5 {
        let node_id = format!("RepeatedWork_{index}");
        let target = format!("results_{index}");
        model.variables.insert(target.clone(), json!([]));
        model.nodes.push(ProcessNode {
            id:node_id.clone(), name:format!("Review branch {index}"),
            kind:ProcessNodeKind::UserTask {
                assignee_user_id:Some(fixture.owner.user_id.clone()),
                output_mapping:Default::default(),
                work: None,
            },
            repeat:Some(ProcessRepeatSpec::MultiInstance {
                mode:ProcessMultiInstanceMode::Parallel,
                input:ProcessMultiInstanceInput::Cardinality { count:16 },
                output_collection_variable:target,
            }),
            activity_io: None,
        });
        model.sequence_flows.push(edge(&format!("Branch_{index}"), "Fanout", &node_id));
        model.sequence_flows.push(edge(&format!("Join_{index}"), &node_id, "Join"));
    }
    model.nodes.push(ProcessNode { id:"Join".into(), name:"Join".into(), kind:ProcessNodeKind::ParallelGateway, repeat:None ,  activity_io: None,});
    model.nodes.push(ProcessNode { id:"End_1".into(), name:"End".into(), kind:ProcessNodeKind::End, repeat:None ,  activity_io: None,});
    model.sequence_flows.push(edge("LeaveJoin", "Join", "End_1"));
    let started = start_model(&fixture, &model);
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let snapshot = repository::runtime_snapshot(&reopened, &fixture.owner,
        &started.instance_id).unwrap();
    let latched = snapshot.repetition_groups.iter().filter(|group| group.terminal_capacity)
        .collect::<Vec<_>>();
    assert_eq!(latched.len(), 1);
    assert_eq!(latched[0].status, tentaflow_protocol::processes::ProcessRepetitionGroupStatus::Incident);
    assert_eq!(snapshot.instance.status, ProcessInstanceStatus::Cancelled);
    assert!(snapshot.repetition_occurrences.iter().all(|row|
        row.status == tentaflow_protocol::processes::ProcessRepetitionOccurrenceStatus::Cancelled));
    assert!(snapshot.user_tasks.iter().all(|task| task.status != ProcessUserTaskStatus::Open));
    let (events, _, _, _) = repository::list_events(&reopened, &fixture.owner,
        &started.instance_id, 0, 200).unwrap();
    let blocked = events.iter().filter(|event| event.kind == "repetition_group_blocked")
        .collect::<Vec<_>>();
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0].data["phase"], "capacity");
    assert_eq!(blocked[0].data["reason"], "active_occurrences");
    assert_eq!(super::call_tests::transition_rows(&fixture).len(), 21);
}

