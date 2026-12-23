// ============ File: script_tests.rs - File-backed ScriptTask behavior tests ============

use super::call_tests::transition_rows;
use super::repository;
use super::runtime::{self, test_support::*};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessModel, ProcessNode, ProcessNodeKind, ProcessMultiInstanceInput, ProcessMultiInstanceMode, ProcessRepeatSpec, ProcessTimerSpec, ProcessTimerStatus};

fn script_model(script: &str, mapping: BTreeMap<String, String>, terminate: bool) -> ProcessModel {
    let mut model = super::model::starter_model();
    model.variables.insert("seed".into(), json!(4));
    model.variables.insert("answer".into(), Value::Null);
    model.nodes.insert(1, ProcessNode {
        id: "Compute".into(), name: "Compute".into(),
        kind: ProcessNodeKind::ScriptTask { script: script.into(), output_mapping: mapping },
        repeat: None,
        activity_io: None,
    });
    if terminate {
        model.nodes[2].kind = ProcessNodeKind::TerminateEnd;
    }
    model.sequence_flows = vec![edge("ToCompute", "Start_1", "Compute"),
        edge("FromCompute", "Compute", "End_1")];
    model
}

/// A Parallel repeated Script with an interrupting deadline whose authored input
/// evaluates `input_expression` and whose body is `script`; started and parked.
fn parallel_script_with_deadline(
    fixture: &Fixture, input_expression: &str, script: &str,
) -> (String, repository::RuntimeSnapshot) {
    let mut model = script_model(script, BTreeMap::new(), false);
    model.variables.insert("results".into(), json!([]));
    model.timer_timezone = Some("UTC".into());
    let compute = model.nodes.iter_mut().find(|node| node.id == "Compute").unwrap();
    compute.repeat = Some(ProcessRepeatSpec::MultiInstance {
        mode: ProcessMultiInstanceMode::Parallel,
        input: ProcessMultiInstanceInput::Cardinality { count: 2 },
        output_collection_variable: "results".into(),
    });
    compute.activity_io = Some(tentaflow_protocol::processes::ProcessActivityIo {
        data_inputs: vec![tentaflow_protocol::processes::ProcessIoDataInput {
            id: "Input_Compute".into(), name: None }],
        data_outputs: Vec::new(),
        input_set_id: "InputSet_Compute".into(),
        input_set: vec!["Input_Compute".into()],
        output_set_id: "OutputSet_Compute".into(),
        output_set: Vec::new(),
        input_associations: vec![tentaflow_protocol::processes::ProcessInputAssociation::CelAssignment {
            id: "Association_Compute_Input".into(),
            from_expression: input_expression.into(),
            target_input_id: "Input_Compute".into(),
        }],
        output_associations: Vec::new(),
        coordinator_output: None,
    });
    model.nodes.extend([
        ProcessNode { id: "OuterTimer".into(), name: "Outer timer".into(),
            kind: ProcessNodeKind::BoundaryTimer {
                attached_to_id: "Compute".into(), cancel_activity: true,
                timer: ProcessTimerSpec::Duration { seconds: 1 },
            }, repeat: None, activity_io: None,},
        ProcessNode { id: "TimeoutEnd".into(), name: "Timeout end".into(),
            kind: ProcessNodeKind::End, repeat: None, activity_io: None,},
    ]);
    model.sequence_flows.push(edge("ToTimeoutEnd", "OuterTimer", "TimeoutEnd"));
    let started = runtime::test_support::start_model(fixture, &model);
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner,
        &started.instance_id).unwrap();
    (started.instance_id, snapshot)
}

fn fire_outer_timer(fixture: &Fixture, snapshot: &repository::RuntimeSnapshot) {
    let timer = snapshot.timers.iter().find(|timer|
        timer.node_id == "OuterTimer" && timer.status == ProcessTimerStatus::Pending).unwrap();
    let due = timer.due_at_ms.unwrap() + 1;
    let candidate = repository::due_timers(&fixture.db, due, 32).unwrap().into_iter()
        .find(|candidate| candidate.timer_id == timer.timer_id).unwrap();
    let timer_snapshot = repository::timer_snapshot(&fixture.db, &candidate).unwrap();
    let fire = super::timers::plan_timer_fire(&timer_snapshot, due, None, None).unwrap();
    repository::fire_timer(&fixture.db, &candidate, &fixture.owner,
        Some(snapshot.instance.revision), repository::ProcessPlanInput::Supplied(&fire), due)
        .unwrap_or_else(|error| panic!("the deadline was refused: {error:#}"));
}

/// A group that holds an incident skips its other ready ordinals (`advance`), so one
/// activation of a repeated task raises exactly one incident without a job. The group
/// names it and an interrupting deadline closes it together with the group.
#[test]
fn an_interrupting_deadline_resolves_the_incident_a_parked_repeated_script_holds() {
    for (input, script, code) in [
        ("1 / 0", "1", "ACTIVITY_IO_INPUT_FAILED"),
    ] {
        let fixture = Fixture::new();
        let (instance_id, snapshot) = parallel_script_with_deadline(&fixture, input, script);
        assert_eq!(snapshot.instance.status, ProcessInstanceStatus::Incident, "{code}");
        assert_eq!(snapshot.incidents.iter().map(|incident| incident.code.as_str())
            .collect::<Vec<_>>(), [code], "{code}: the second ordinal is not activated");
        assert_eq!(snapshot.repetition_groups[0].terminal_incident_id.as_deref(),
            Some(snapshot.incidents[0].incident_id.as_str()), "{code}");
        fire_outer_timer(&fixture, &snapshot);
        let closed = repository::runtime_snapshot(&fixture.db, &fixture.owner, &instance_id)
            .unwrap();
        assert_eq!(closed.instance.status, ProcessInstanceStatus::Completed, "{code}");
        assert!(closed.incidents.is_empty(), "{code}: no incident may outlive the group");
    }
}

/// Start -> Review (user task) -> repeated Script whose output IO fails -> End.
fn review_then_repeated_script_with_failing_output(fixture: &Fixture) -> ProcessModel {
    use tentaflow_protocol::processes::{ProcessActivityIo, ProcessBodyModeling, ProcessDataObject,
        ProcessDataObjectReference, ProcessIoDataOutput, ProcessOutputAssociation};
    let mut model = script_model("1", BTreeMap::new(), false);
    model.variables.insert("results".into(), json!([]));
    model.variables.insert("mapped".into(), Value::Null);
    model.modeling = Some(ProcessBodyModeling {
        data_objects: vec![ProcessDataObject { id: "Object_Compute".into(), name: None }],
        data_object_references: vec![ProcessDataObjectReference {
            id: "Ref_Compute".into(), name: None, data_object_ref: "Object_Compute".into(),
            variable_binding_key: Some("mapped".into()) }],
        ..ProcessBodyModeling::default()
    });
    let compute = model.nodes.iter_mut().find(|node| node.id == "Compute").unwrap();
    compute.repeat = Some(ProcessRepeatSpec::MultiInstance {
        mode: ProcessMultiInstanceMode::Sequential,
        input: ProcessMultiInstanceInput::Cardinality { count: 1 },
        output_collection_variable: "results".into(),
    });
    compute.activity_io = Some(ProcessActivityIo {
        data_inputs: Vec::new(),
        data_outputs: vec![ProcessIoDataOutput {
            id: "Output_Compute".into(), name: None, value_expression: "1 / 0".into() }],
        input_set_id: "InputSet_Compute".into(), input_set: Vec::new(),
        output_set_id: "OutputSet_Compute".into(), output_set: vec!["Output_Compute".into()],
        input_associations: Vec::new(),
        output_associations: vec![ProcessOutputAssociation {
            id: "Association_Compute".into(), source_output_id: "Output_Compute".into(),
            target_object_ref_id: "Ref_Compute".into() }],
        coordinator_output: None,
    });
    model.nodes.insert(1, ProcessNode {
        id: "Review".into(), name: "Review".into(),
        kind: ProcessNodeKind::UserTask {
            assignee_user_id: Some(fixture.owner.user_id.clone()),
            output_mapping: BTreeMap::new(),
            work: None,
        },
        repeat: None,
        activity_io: None,
    });
    model.sequence_flows = vec![edge("ToReview", "Start_1", "Review"),
        edge("ToCompute", "Review", "Compute"), edge("FromCompute", "Compute", "End_1")];
    model
}

/// The open defect of the repeated Script: a failing OUTPUT association is not
/// admitted by the validator. Reached after a wait state the refusal lands on the
/// later transition, and nothing is written.
#[test]
fn a_user_task_completion_reaching_a_repeated_script_with_failing_output_is_refused_whole() {
    let fixture = Fixture::new();
    let model = review_then_repeated_script_with_failing_output(&fixture);
    let started = start_model(&fixture, &model);
    assert_eq!(started.status, ProcessInstanceStatus::Waiting);
    let before = repository::runtime_snapshot(&fixture.db, &fixture.owner,
        &started.instance_id).unwrap();
    let task = before.user_tasks.iter().find(|task| task.node_id == "Review").unwrap();
    let rows = transition_rows(&fixture);
    let refusal = repository::complete_user_task(&fixture.db, &fixture.owner,
        &stamp("complete review"), &started.instance_id, &task.user_task_id,
        before.instance.revision, &Value::Null, None, repository::ProcessPlanInput::Canonical,
        chrono::Utc::now().timestamp_millis()).unwrap_err();
    assert!(format!("{refusal:#}").contains("accepted repetition occurrence lacks its source event"),
        "{refusal:#}");
    assert_eq!(transition_rows(&fixture), rows, "the refused completion wrote nothing");
    let after = repository::runtime_snapshot(&fixture.db, &fixture.owner,
        &started.instance_id).unwrap();
    assert_eq!(after.instance.revision, before.instance.revision);
    assert_eq!(after.instance.status, ProcessInstanceStatus::Waiting);
    assert!(after.incidents.is_empty(), "no incident: the command only fails");
    assert!(after.user_tasks.iter().any(|row| row.user_task_id == task.user_task_id
        && row.status == tentaflow_protocol::processes::ProcessUserTaskStatus::Open));
}

