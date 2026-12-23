// ============ File: send_boundary_tests.rs - Durable pending Send boundary behavior ============

use super::messages::test_support::start_version;
use super::repository::{self, ProcessPlanInput};
use super::runtime::test_support::{edge, publish_model, Fixture};
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessNode, ProcessNodeKind, ProcessTimerSpec};

pub(super) fn timer_bound_send_model(
    definition_id: &str,
    instance_id: &str,
) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = super::send_receive_tests::send_model(definition_id, instance_id);
    model.timer_timezone = Some("UTC".into());
    model.nodes.push(ProcessNode {
        id: "SendTimer".into(),
        name: "Send admission deadline".into(),
        kind: ProcessNodeKind::BoundaryTimer {
            attached_to_id: "Send_1".into(),
            cancel_activity: true,
            timer: ProcessTimerSpec::Duration { seconds: 1 },
        },
        repeat: None,
        activity_io: None,
    });
    model.nodes.push(ProcessNode {
        id: "TimeoutEnd".into(),
        name: "Deadline reached".into(),
        kind: ProcessNodeKind::End,
        repeat: None,
        activity_io: None,
    });
    model
        .sequence_flows
        .push(edge("TimeoutFlow", "SendTimer", "TimeoutEnd"));
    model
}

fn message_bound_send_model(
    definition_id: &str,
    instance_id: &str,
) -> tentaflow_protocol::processes::ProcessModel {
    use std::collections::BTreeMap;
    let mut model = super::send_receive_tests::send_model(definition_id, instance_id);
    model.nodes.push(ProcessNode {
        id: "SendMessage".into(),
        name: "Send admission interrupted".into(),
        kind: ProcessNodeKind::BoundaryMessage {
            attached_to_id: "Send_1".into(),
            cancel_activity: true,
            message_ref: "Evidence".into(),
            correlation_expression: "'case-1'".into(),
            output_mapping: BTreeMap::new(),
        },
        repeat: None,
        activity_io: None,
    });
    model.nodes.push(ProcessNode {
        id: "MessageEnd".into(),
        name: "Interrupted".into(),
        kind: ProcessNodeKind::End,
        repeat: None,
        activity_io: None,
    });
    model
        .sequence_flows
        .push(edge("MessageFlow", "SendMessage", "MessageEnd"));
    model
}

#[test]
fn message_commit_wins_a_real_prewrite_race_against_pending_send_admission() {
    use super::messages::test_support::{catch_target, envelope, send};
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;

    let fixture = Fixture::new();
    let target = publish_model(&fixture, &super::send_receive_tests::receive_model());
    let receiver = start_version(&fixture, &target);
    let sender = publish_model(
        &fixture,
        &message_bound_send_model(&target.definition_id, &receiver.instance_id),
    );
    let pending = start_version(&fixture, &sender);
    let snapshot =
        repository::runtime_snapshot(&fixture.db, &fixture.owner, &pending.instance_id).unwrap();
    let waiting_id = snapshot
        .tokens
        .iter()
        .find(|token| token.node_id == "Send_1" && token.status == "waiting")
        .unwrap()
        .token_id
        .clone();
    let boundary_id = snapshot
        .subscriptions
        .iter()
        .find(|subscription| subscription.node_id == "SendMessage")
        .unwrap()
        .subscription_id
        .clone();
    let candidate = envelope(
        catch_target(&sender, Some(&pending.instance_id), Some(&boundary_id)),
        serde_json::Value::Null,
    );
    send(&fixture, &candidate);
    let (ready_tx, ready_rx) = sync_channel(1);
    let (resume_tx, resume_rx) = sync_channel(1);
    let db = fixture.db.clone();
    let waiting_for_thread = waiting_id.clone();
    std::thread::scope(|scope| {
        let resume_tx = resume_tx;
        let worker = scope.spawn(move || {
            repository::SEND_ADMISSION_PREFLIGHT
                .with(|gate| *gate.borrow_mut() = Some((ready_tx, resume_rx)));
            repository::admit_pending_send(
                &db,
                &waiting_for_thread,
                chrono::Utc::now().timestamp_millis(),
                ProcessPlanInput::Canonical,
            )
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let drained =
            super::messages::drain_pending(&fixture.db, chrono::Utc::now().timestamp_millis());
        let after_message = super::signal_proof_tests::all_transition_rows(&fixture);
        resume_tx.send(()).unwrap();
        drained.completion.unwrap();
        assert_eq!(drained.delivered, 1);
        assert!(worker.join().unwrap().unwrap().is_none());
        assert_eq!(
            super::signal_proof_tests::all_transition_rows(&fixture),
            after_message
        );
    });
    let history =
        repository::list_events(&fixture.db, &fixture.owner, &pending.instance_id, 0, 200)
            .unwrap()
            .0;
    assert_eq!(
        history
            .iter()
            .filter(|event| event.kind == "message_delivered")
            .count(),
        1
    );
    assert_eq!(
        history
            .iter()
            .filter(|event| event.kind == "send_task_admitted")
            .count(),
        0
    );
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    assert!(repository::admit_pending_send(
        &reopened,
        &waiting_id,
        chrono::Utc::now().timestamp_millis(),
        ProcessPlanInput::Canonical
    )
    .unwrap()
    .is_none());
}

#[test]
fn revoked_initiator_cannot_dispatch_pending_send_and_gets_one_factual_failure() {
    let fixture = Fixture::new();
    let target = publish_model(&fixture, &super::send_receive_tests::receive_model());
    let receiver = start_version(&fixture, &target);
    let source = publish_model(
        &fixture,
        &timer_bound_send_model(&target.definition_id, &receiver.instance_id),
    );
    let pending = start_version(&fixture, &source);
    let snapshot =
        repository::runtime_snapshot(&fixture.db, &fixture.owner, &pending.instance_id).unwrap();
    let waiting = snapshot
        .tokens
        .iter()
        .find(|token| token.node_id == "Send_1" && token.status == "waiting")
        .unwrap()
        .token_id
        .clone();
    assert!(crate::services::org::repo::remove_membership(
        &fixture.db,
        &fixture.owner.org_id,
        &fixture.owner.user_id,
        None,
    )
    .unwrap());
    let committed = repository::admit_pending_send(
        &fixture.db,
        &waiting,
        chrono::Utc::now().timestamp_millis(),
        ProcessPlanInput::Canonical,
    )
    .unwrap()
    .unwrap();
    assert_eq!(committed.instance.status, ProcessInstanceStatus::Incident);
    let conn = fixture.db.read().unwrap();
    let facts: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bpmn_events WHERE instance_id=?1 AND kind='send_admission_failed' \
         AND json_extract(data_json,'$.code')='SEND_ADMISSION_AUTHORITY_DENIED'",
        [&pending.instance_id], |row| row.get(0)).unwrap();
    let outbox: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM bpmn_messages WHERE source_instance_id=?1",
            [&pending.instance_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(facts, 1);
    assert_eq!(outbox, 0);
    drop(conn);
    assert!(repository::admit_pending_send(
        &fixture.db,
        &waiting,
        chrono::Utc::now().timestamp_millis(),
        ProcessPlanInput::Canonical
    )
    .unwrap()
    .is_none());
}

