// ============ File: field_rule_tests.rs - a field that is not there, in the inputs of a step and in what a process sends ============

use std::collections::BTreeMap;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tentaflow_protocol::processes::{
    ProcessActivityIo, ProcessFieldRule, ProcessInputAssociation, ProcessInstanceStatus,
    ProcessIoDataInput, ProcessModel, ProcessNode, ProcessNodeKind, ProcessUserTaskInputValue,
    ProcessVersion,
};

use super::messages::test_support::{complete, start_version};
use super::repository::{self, RuntimeSnapshot};
use super::runtime::test_support::{edge, publish_model, user_model, Fixture};

const ASKS: &str = "vars.zgloszenie.pesel";

/// The version as a node stored it before publishing set a rule: the same
/// model without the field, so its cases read a missing field as they did.
fn published_before_the_rule(fixture: &Fixture, model: &ProcessModel) -> ProcessVersion {
    let mut version = publish_model(fixture, model);
    assert_eq!(
        version.model.field_rule,
        ProcessFieldRule::Strict,
        "publishing sets the rule"
    );
    version.model.field_rule = ProcessFieldRule::Lenient;
    let model_json = serde_json::to_string(&version.model).unwrap();
    assert!(
        !model_json.contains("field_rule"),
        "an old version has no such field"
    );
    let read_back: ProcessModel = serde_json::from_str(&model_json).unwrap();
    assert_eq!(
        serde_json::to_string(&read_back).unwrap(),
        model_json,
        "its bytes stay as they were"
    );
    version.model_sha256 = hex::encode(Sha256::digest(model_json.as_bytes()));
    let conn = fixture.db.write().unwrap();
    conn.execute(
        "UPDATE bpmn_versions SET model_json=?1, model_sha256=?2 WHERE definition_id=?3 AND version=?4",
        rusqlite::params![model_json, version.model_sha256, version.definition_id, version.version],
    )
    .unwrap();
    version
}

fn snapshot(fixture: &Fixture, instance_id: &str) -> RuntimeSnapshot {
    repository::runtime_snapshot(&fixture.db, &fixture.owner, instance_id).unwrap()
}

/// What the first input of a waiting task holds, as its reader sees it.
fn first_input(
    fixture: &Fixture,
    instance_id: &str,
    user_task_id: &str,
) -> ProcessUserTaskInputValue {
    repository::get_user_task(&fixture.db, &fixture.owner, instance_id, user_task_id)
        .unwrap()
        .activity_inputs[0]
        .value
        .clone()
}

/// Start -> a task whose one input is `expression` over the request -> End.
fn task_reading(expression: &str, request: Value) -> ProcessModel {
    let mut model = user_model(None);
    model.variables.insert("zgloszenie".into(), request);
    let work = &mut model.nodes[1];
    work.kind = ProcessNodeKind::UserTask {
        assignee_user_id: None,
        output_mapping: BTreeMap::new(),
        work: None,
    };
    work.activity_io = Some(ProcessActivityIo {
        data_inputs: vec![ProcessIoDataInput {
            id: "Input_Pesel".into(),
            name: Some("PESEL".into()),
        }],
        data_outputs: Vec::new(),
        input_set_id: "InputSet_Work".into(),
        input_set: vec!["Input_Pesel".into()],
        output_set_id: "OutputSet_Work".into(),
        output_set: Vec::new(),
        input_associations: vec![ProcessInputAssociation::CelAssignment {
            id: "Association_Pesel".into(),
            from_expression: expression.into(),
            target_input_id: "Input_Pesel".into(),
        }],
        output_associations: Vec::new(),
        coordinator_output: None,
    });
    model
}

#[test]
fn a_case_of_a_version_published_before_the_rule_reads_a_missing_field_as_it_did() {
    let fixture = Fixture::new();
    let version = published_before_the_rule(&fixture, &task_reading(ASKS, Value::Null));
    let waiting = start_version(&fixture, &version);
    assert_eq!(waiting.status, ProcessInstanceStatus::Waiting);
    let task = &waiting.user_tasks[0];
    assert_eq!(
        first_input(&fixture, &waiting.instance_id, &task.user_task_id),
        ProcessUserTaskInputValue::Present(json!(false))
    );
    // Completing the task checks the captured input again, under the same rule.
    let done = complete(&fixture, &waiting.instance_id, &task.user_task_id);
    assert_eq!(done.status, ProcessInstanceStatus::Completed);
    assert!(snapshot(&fixture, &waiting.instance_id)
        .incidents
        .is_empty());
}

#[test]
fn a_case_of_a_new_version_stops_at_the_step_whose_input_asks_for_a_missing_field() {
    for request in [Value::Null, json!("85010112345"), json!({"imie": "Anna"})] {
        let fixture = Fixture::new();
        let version = publish_model(&fixture, &task_reading(ASKS, request.clone()));
        let started = start_version(&fixture, &version);
        let case = snapshot(&fixture, &started.instance_id);
        assert_eq!(
            case.instance.status,
            ProcessInstanceStatus::Incident,
            "{request}"
        );
        assert!(
            case.user_tasks.is_empty(),
            "{request}: no task without its input"
        );
        let [incident] = case.incidents.as_slice() else {
            panic!("{request}: one incident, not {:?}", case.incidents);
        };
        assert_eq!(
            (incident.code.as_str(), incident.node_id.as_deref()),
            ("ACTIVITY_IO_INPUT_FAILED", Some("Work"))
        );
        let named = format!("expression `{ASKS}`: the field `{ASKS}` is not there");
        assert!(
            incident.message.contains(&named),
            "{request}: {}",
            incident.message
        );
    }
    let fixture = Fixture::new();
    let present = publish_model(
        &fixture,
        &task_reading(ASKS, json!({"pesel": "85010112345"})),
    );
    let waiting = start_version(&fixture, &present);
    assert_eq!(
        first_input(
            &fixture,
            &waiting.instance_id,
            &waiting.user_tasks[0].user_task_id
        ),
        ProcessUserTaskInputValue::Present(json!("85010112345")),
        "a field that is there is read as before"
    );
}

#[test]
fn a_gateway_condition_on_a_missing_field_is_read_as_before() {
    let mut model = super::model::starter_model();
    model.variables.insert("zgloszenie".into(), Value::Null);
    model.nodes.insert(
        1,
        ProcessNode {
            id: "Pilne".into(),
            name: "Czy pilne".into(),
            kind: ProcessNodeKind::ExclusiveGateway {
                default_flow_id: Some("Zwykle".into()),
            },
            repeat: None,
            activity_io: None,
        },
    );
    model.nodes.push(ProcessNode {
        id: "Dyzur".into(),
        name: "Lekarz dyżurny".into(),
        kind: ProcessNodeKind::UserTask {
            assignee_user_id: None,
            output_mapping: BTreeMap::new(),
            work: None,
        },
        repeat: None,
        activity_io: None,
    });
    let mut urgent = edge("Pilnie", "Pilne", "Dyzur");
    urgent.condition = Some("vars.zgloszenie.pilne == true".into());
    model.sequence_flows = vec![
        edge("DoPilne", "Start_1", "Pilne"),
        urgent,
        edge("Zwykle", "Pilne", "End_1"),
        edge("OdDyzuru", "Dyzur", "End_1"),
    ];
    let fixture = Fixture::new();
    let version = publish_model(&fixture, &model);
    assert_eq!(version.model.field_rule, ProcessFieldRule::Strict);
    let done = start_version(&fixture, &version);
    assert_eq!(
        done.status,
        ProcessInstanceStatus::Completed,
        "the ordinary way is taken"
    );
    assert!(snapshot(&fixture, &done.instance_id).incidents.is_empty());
}

#[test]
fn a_message_with_a_missing_field_is_not_sent() {
    let fixture = Fixture::new();
    let target = publish_model(&fixture, &super::send_receive_tests::receive_model());
    let receiver = start_version(&fixture, &target);
    let mut model =
        super::send_receive_tests::send_model(&target.definition_id, &receiver.instance_id);
    model.variables.insert("zgloszenie".into(), Value::Null);
    let ProcessNodeKind::SendTask {
        payload_expression, ..
    } = &mut model.nodes[1].kind
    else {
        panic!("the second node sends");
    };
    *payload_expression = format!("{{'pesel': {ASKS}}}");
    let sent = |instance_id: &str| -> Vec<Value> {
        let conn = fixture.db.read().unwrap();
        let mut rows = conn
            .prepare("SELECT payload_json FROM bpmn_messages WHERE source_instance_id=?1")
            .unwrap();
        let payloads = rows
            .query_map([instance_id], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|payload| serde_json::from_str(&payload.unwrap()).unwrap())
            .collect();
        payloads
    };

    let refused = start_version(&fixture, &publish_model(&fixture, &model));
    let case = snapshot(&fixture, &refused.instance_id);
    assert_eq!(case.instance.status, ProcessInstanceStatus::Incident);
    let [incident] = case.incidents.as_slice() else {
        panic!("one incident, not {:?}", case.incidents);
    };
    assert_eq!(incident.code, "MESSAGE_EXPRESSION_ERROR");
    assert!(
        incident
            .message
            .contains(&format!("the field `{ASKS}` is not there")),
        "{}",
        incident.message
    );
    assert!(
        sent(&refused.instance_id).is_empty(),
        "nothing leaves the process"
    );

    let old = start_version(&fixture, &published_before_the_rule(&fixture, &model));
    assert_eq!(old.status, ProcessInstanceStatus::Completed);
    assert_eq!(
        sent(&old.instance_id),
        [json!({"pesel": false})],
        "an old version sends as it did"
    );
}
