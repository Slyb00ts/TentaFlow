// ============ File: send_receive_tests.rs - File-backed SendTask admission and ReceiveTask delivery ============

use super::messages::{self, test_support::*};
use super::repository::{self, MessageSelection};
use super::runtime::test_support::{edge, publish_model, stamp, Fixture};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessMessageDeclaration, ProcessMessageTargetSpec, ProcessNode, ProcessNodeKind, ProcessSubscriptionStatus};

pub(super) fn receive_model() -> tentaflow_protocol::processes::ProcessModel {
    let mut model = receiving_model(false, false);
    let node = model.nodes.iter_mut().find(|node| node.id == "Catch_1").unwrap();
    node.kind = ProcessNodeKind::ReceiveTask {
        message_ref: "Message_1".into(),
        correlation_expression: "'case-1'".into(),
        output_mapping: BTreeMap::from([("received".into(), "outputs".into())]),
    };
    model
}

pub(super) fn send_model(target_definition: &str, target_instance: &str) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = super::model::starter_model();
    model.messages.push(ProcessMessageDeclaration {
        message_id: "Evidence".into(), name: "EvidenceReady".into(),
    });
    model.nodes.insert(1, ProcessNode { id: "Send_1".into(), name: "Admit evidence".into(),
        kind: ProcessNodeKind::SendTask {
            message_ref: "Evidence".into(),
            target: ProcessMessageTargetSpec::Catch {
                definition_id: target_definition.into(),
                instance_id_expression: Some(serde_json::to_string(target_instance).unwrap()),
                subscription_id_expression: None,
            },
            correlation_expression: "'case-1'".into(),
            payload_expression: "{'value': 42}".into(), ttl_seconds: 120,
        }, repeat: None, activity_io: None,});
    model.sequence_flows = vec![edge("ToSend", "Start_1", "Send_1"),
        edge("ToEnd", "Send_1", "End_1")];
    model
}

#[test]
fn two_receive_waits_keep_a_broad_message_ambiguous_and_exact_delivery_single_consumer() {
    let fixture = Fixture::new();
    let version = publish_model(&fixture, &receive_model());
    let first = start_version(&fixture, &version);
    let second = start_version(&fixture, &version);
    let broad = envelope(catch_target(&version, None, None), Value::Null);
    send(&fixture, &broad);
    let at_ms = chrono::Utc::now().timestamp_millis();
    let candidate = repository::due_messages(&fixture.db, at_ms, 32).unwrap()
        .into_iter().find(|item| item.key.message_id == broad.message_id).unwrap();
    assert!(matches!(repository::message_snapshot(&fixture.db, &candidate).unwrap(),
        MessageSelection::Ambiguous));
    let exact = envelope(catch_target(&version, Some(&first.instance_id),
        Some(&first.subscriptions[0].subscription_id)), json!({"value":1}));
    send(&fixture, &exact);
    let at_ms = chrono::Utc::now().timestamp_millis();
    let candidate = repository::due_messages(&fixture.db, at_ms, 32).unwrap()
        .into_iter().find(|item| item.key.message_id == exact.message_id).unwrap();
    let MessageSelection::Ready(prepared) = repository::message_snapshot(&fixture.db, &candidate).unwrap()
        else { panic!("the exact subscription must be selected") };
    let plan = messages::plan_message_delivery(&prepared, at_ms, None).unwrap();
    repository::deliver_message(&fixture.db, &prepared, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap().unwrap();
    assert_eq!(repository::get_instance(&fixture.db, &fixture.owner,
        &first.instance_id, None).unwrap().status, ProcessInstanceStatus::Completed);
    assert_eq!(repository::get_instance(&fixture.db, &fixture.owner,
        &second.instance_id, None).unwrap().subscriptions[0].status,
        ProcessSubscriptionStatus::Open);
    assert!(repository::deliver_message(&fixture.db, &prepared, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap().is_none());
}

#[test]
fn cancelling_receive_wait_prevents_late_completion_and_preserves_pending_message_identity() {
    let fixture = Fixture::new();
    let version = publish_model(&fixture, &receive_model());
    let receiver = start_version(&fixture, &version);
    let message = envelope(catch_target(&version, Some(&receiver.instance_id),
        Some(&receiver.subscriptions[0].subscription_id)), json!({"value":7}));
    send(&fixture, &message);
    let at_ms = chrono::Utc::now().timestamp_millis();
    let candidate = repository::due_messages(&fixture.db, at_ms, 32).unwrap().into_iter()
        .find(|item| item.key.message_id == message.message_id).unwrap();
    repository::cancel_instance(&fixture.db, &fixture.owner,
        &stamp("cancel receive wait"), &receiver.instance_id, receiver.revision).unwrap();
    assert!(repository::message_snapshot(&fixture.db, &candidate).is_err());
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let instance = repository::get_instance(&reopened, &fixture.owner,
        &receiver.instance_id, None).unwrap();
    assert_eq!(instance.status, ProcessInstanceStatus::Cancelled);
    assert_eq!(instance.subscriptions[0].status, ProcessSubscriptionStatus::Cancelled);
    let events = repository::list_events(&reopened, &fixture.owner,
        &receiver.instance_id, 0, 200).unwrap().0;
    assert_eq!(events.iter().filter(|event| event.kind == "receive_task_opened").count(), 1);
    assert_eq!(events.iter().filter(|event| event.kind == "receive_task_completed").count(), 0);
    assert_eq!(events.iter().filter(|event| event.kind == "message_delivered").count(), 0);
}

