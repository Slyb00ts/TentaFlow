// ============ File: activity_io_tests.rs - authenticated activity IO results and retained output failures ============

use serde_json::{json, Value};
use uuid::Uuid;
use tentaflow_protocol::processes::{ProcessActivityIo, ProcessBodyModeling, ProcessDataObject, ProcessDataObjectReference, ProcessInputAssociation, ProcessIoDataInput, ProcessIoDataOutput, ProcessMessageStatus, ProcessOutputAssociation, ProcessTimerStatus, ProcessUserTaskInputValue};

use super::repository::{self, AcceptedInputRef, ProcessPlanInput};
use super::runtime::{
    self,
    test_support::{stamp, start_model, user_model, Fixture},
};

fn configured_user_with_shared_inputs(
    input_count: usize,
) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = user_model(None);
    model.variables.insert("shared".into(), Value::Null);
    let mut data_objects = Vec::with_capacity(input_count);
    let mut data_object_references = Vec::with_capacity(input_count);
    let mut data_inputs = Vec::with_capacity(input_count);
    let mut input_set = Vec::with_capacity(input_count);
    let mut input_associations = Vec::with_capacity(input_count);
    for position in 0..input_count {
        let input_id = format!("Input_{position}");
        let object_id = format!("Object_Input_{position}");
        let reference_id = format!("Ref_Input_{position}");
        data_objects.push(ProcessDataObject {
            id: object_id.clone(),
            name: None,
        });
        data_object_references.push(ProcessDataObjectReference {
            id: reference_id.clone(),
            name: None,
            data_object_ref: object_id,
            variable_binding_key: Some("shared".into()),
        });
        data_inputs.push(ProcessIoDataInput {
            id: input_id.clone(),
            name: Some(format!("Input {position}")),
        });
        input_set.push(input_id.clone());
        input_associations.push(ProcessInputAssociation::DirectRef {
            id: format!("Association_Input_{position}"),
            source_object_ref_id: reference_id,
            target_input_id: input_id,
        });
    }
    model.modeling = Some(ProcessBodyModeling {
        data_objects,
        data_object_references,
        ..ProcessBodyModeling::default()
    });
    model.nodes[1].activity_io = Some(ProcessActivityIo {
        data_inputs,
        data_outputs: Vec::new(),
        input_set_id: "InputSet_Work".into(),
        input_set,
        output_set_id: "OutputSet_Work".into(),
        output_set: Vec::new(),
        input_associations,
        output_associations: Vec::new(),
        coordinator_output: None,
    });
    model
}

fn configured_send(
    target_definition: &str,
    target_instance: &str,
    expression: &str,
    with_boundary: bool,
) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = if with_boundary {
        super::send_boundary_tests::timer_bound_send_model(target_definition, target_instance)
    } else {
        super::send_receive_tests::send_model(target_definition, target_instance)
    };
    model.variables.insert("mapped".into(), Value::Null);
    model.modeling = Some(ProcessBodyModeling {
        data_objects: vec![ProcessDataObject {
            id: "Object_Send".into(), name: None,
        }],
        data_object_references: vec![ProcessDataObjectReference {
            id: "Ref_Send".into(), name: None,
            data_object_ref: "Object_Send".into(),
            variable_binding_key: Some("mapped".into()),
        }],
        ..ProcessBodyModeling::default()
    });
    model.nodes[1].activity_io = Some(ProcessActivityIo {
        data_inputs: Vec::new(),
        data_outputs: vec![ProcessIoDataOutput {
            id: "Output_Send".into(), name: None,
            value_expression: expression.into(),
        }],
        input_set_id: "InputSet_Send".into(), input_set: Vec::new(),
        output_set_id: "OutputSet_Send".into(),
        output_set: vec!["Output_Send".into()],
        input_associations: Vec::new(),
        output_associations: vec![ProcessOutputAssociation {
            id: "Association_Send".into(),
            source_output_id: "Output_Send".into(),
            target_object_ref_id: "Ref_Send".into(),
        }],
        coordinator_output: None,
    });
    model
}

#[test]
fn pending_send_io_admission_preserves_its_captured_input_and_rejects_forged_outbox_facts() {
    let fixture = Fixture::new();
    let receiver_version = runtime::test_support::publish_model(
        &fixture, &super::send_receive_tests::receive_model());
    let receiver = super::messages::test_support::start_version(&fixture, &receiver_version);
    let sender = start_model(&fixture, &configured_send(
        &receiver_version.definition_id, &receiver.instance_id, "outputs.value", true,
    ));
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner,
        &sender.instance_id).unwrap();
    let waiting = snapshot.tokens.iter().find(|token|
        token.node_id == "Send_1" && token.status == "waiting").unwrap();
    let timer = snapshot.timers.iter().find(|timer|
        timer.node_id == "SendTimer" && timer.token_id.as_deref() == Some(waiting.token_id.as_str())).unwrap();
    let events = repository::list_events(&fixture.db, &fixture.owner,
        &sender.instance_id, 0, 100).unwrap().0;
    let captured = events.iter().position(|event|
        event.kind == "activity_io_input_captured").unwrap();
    let pending = events.iter().position(|event| event.kind == "send_task_pending").unwrap();
    assert!(captured < pending);
    assert_eq!(snapshot.activity_io_witnesses.iter().filter(|row|
        row.activity_kind == "send" && row.phase == "input_captured"
            && row.token_id == waiting.token_id).count(), 1);
    let at_ms = chrono::Utc::now().timestamp_millis();
    let entry = AcceptedInputRef::SendAdmission {
        instance_id: sender.instance_id.clone(),
        scope_id: waiting.scope_id.clone(),
        node_id: waiting.node_id.clone(),
        pending_token_id: waiting.token_id.clone(),
        pending_event_id: events[pending].event_id.clone(),
        expected_instance_revision: snapshot.instance.revision,
    };
    let plan = runtime::plan_send_admission(&snapshot, &waiting.token_id,
        &events[pending].event_id, at_ms, entry, None, None).unwrap();
    let admitted = plan.events.iter().position(|event|
        event.kind == "send_task_admitted").unwrap();
    let applied = plan.events.iter().position(|event|
        event.kind == "activity_io_output_applied").unwrap();
    assert!(admitted < applied);
    assert_eq!(plan.create_messages.len(), 1);
    let before = super::call_tests::transition_rows(&fixture);
    let mut wrong_id = plan.clone();
    wrong_id.create_messages[0].message.message_id = Uuid::new_v4().to_string();
    let mut wrong_payload = plan.clone();
    wrong_payload.create_messages[0].message.payload = json!({"value": 43});
    let mut wrong_event = plan.clone();
    wrong_event.event_ids.insert(admitted, Uuid::new_v4().to_string());
    for (label, forged) in [
        ("outbox message ID", wrong_id),
        ("accepted payload", wrong_payload),
        ("admission event UUID", wrong_event),
    ] {
        let rejected = repository::admit_pending_send(&fixture.db, &waiting.token_id,
            at_ms, ProcessPlanInput::Supplied(&forged)).unwrap_err();
        assert!(!format!("{rejected:#}").is_empty(), "{label} lacked a refusal");
        assert_eq!(super::call_tests::transition_rows(&fixture), before,
            "{label} changed durable rows");
    }
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let committed = repository::admit_pending_send(&reopened, &waiting.token_id,
        at_ms, ProcessPlanInput::Supplied(&plan)).unwrap().unwrap();
    assert_eq!(committed.instance.variables["mapped"], 42);
    assert!(repository::admit_pending_send(&reopened, &waiting.token_id,
        at_ms, ProcessPlanInput::Supplied(&plan)).unwrap().is_none());
    let final_events = repository::list_events(&reopened, &fixture.owner,
        &sender.instance_id, 0, 100).unwrap().0;
    assert_eq!(final_events.iter().filter(|event|
        event.kind == "send_task_admitted").count(), 1);
    let final_snapshot = repository::runtime_snapshot(&reopened, &fixture.owner,
        &sender.instance_id).unwrap();
    assert_eq!(final_snapshot.timers.iter().find(|candidate|
        candidate.timer_id == timer.timer_id).unwrap().status,
        ProcessTimerStatus::Cancelled);
    assert_eq!(final_snapshot.activity_io_witnesses.iter().filter(|row|
        row.activity_kind == "send" && row.phase == "output_applied"
            && row.result == Some(json!({"value": 42}))).count(), 1);
    let message_id = final_events.iter().find(|event|
        event.kind == "send_task_admitted").unwrap().data["message_id"].as_str().unwrap();
    assert_eq!(repository::get_message(&reopened, &fixture.owner,
        &fixture.owner.user_id, message_id).unwrap().message.status,
        ProcessMessageStatus::Pending);
}

#[test]
fn writer_rejects_a_forged_plan_whose_task_detail_exceeds_the_wire_budget() {
    let fixture = Fixture::new();
    let model = configured_user_with_shared_inputs(16);
    let version = runtime::test_support::publish_model(&fixture, &model);
    let start_node_id = runtime::test_support::ordinary_start_id(&version.model).to_owned();
    // An honest plan can never reach the 900 KiB task detail budget, because the 384 KiB
    // capture event of the same inputs is exhausted first; only a forged plan can.
    let low_variables = json!({"shared": "x".repeat(8 * 1024)});
    let forged_instance_id = Uuid::new_v4().to_string();
    let forged_command = stamp("reject forged oversized user task detail");
    let at_ms = chrono::Utc::now().timestamp_millis();
    let valid_plan = runtime::plan_start(
        &version.model,
        &version.model.process_id,
        &start_node_id,
        &forged_instance_id,
        &fixture.owner,
        &version.definition_id,
        version.version,
        low_variables.clone(),
        runtime::StartCause::Manual,
        at_ms,
        runtime::test_support::manual_input(&forged_command),
        None,
    )
    .unwrap();
    let low_inputs = valid_plan
        .activity_io_inputs
        .iter()
        .find_map(|fact| match fact {
            repository::ActivityIoInputFact::Captured { inputs, .. } => Some(inputs.clone()),
            repository::ActivityIoInputFact::Failed { .. } => None,
        })
        .unwrap();
    assert_eq!(low_inputs.len(), 16);

    let high_value = Value::String("x".repeat(super::model::MAX_VARIABLE_BYTES - 64));
    let high_variables = json!({"shared": high_value});
    let high_inputs = low_inputs
        .iter()
        .cloned()
        .map(|mut input| {
            input.observed = repository::IoObservedValue::Present {
                value: high_variables["shared"].clone(),
            };
            input
        })
        .collect::<Vec<_>>();
    let mut forged = valid_plan.clone();
    forged.start_variables = Some(high_variables.clone());
    forged.variables = high_variables.clone();
    for fact in &mut forged.activity_io_inputs {
        if let repository::ActivityIoInputFact::Captured { inputs, .. } = fact {
            *inputs = high_inputs.clone();
        }
    }
    for event in &mut forged.events {
        if event.kind == "activity_io_input_captured" {
            event.data["inputs"] = serde_json::to_value(&high_inputs).unwrap();
        }
    }
    for task in &mut forged.create_user_tasks {
        for input in &mut task.activity_inputs {
            input.value = ProcessUserTaskInputValue::Present(high_variables["shared"].clone());
        }
    }
    let before = super::call_tests::transition_rows(&fixture);
    let error = repository::start_instance(
        &fixture.db,
        &fixture.owner,
        &forged_command,
        &forged_instance_id,
        &version.definition_id,
        version.version,
        &high_variables,
        None,
        None,
        repository::ProcessPlanInput::Supplied(&forged),
        at_ms,
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("wire budget"), "{error:#}");
    assert_eq!(super::call_tests::transition_rows(&fixture), before);
}

