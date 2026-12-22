// ============ File: simulation_message_tests.rs - messages, signals and event races on the virtual clock ============

use std::collections::BTreeMap;

use serde_json::json;
use tentaflow_protocol::processes::{
    ProcessInstanceStatus, ProcessMessageStatus, ProcessModel, ProcessNode, ProcessNodeKind,
    ProcessTimerSpec,
};

use super::messages::test_support::receiving_model;
use super::runtime::test_support::edge;
use super::simulation::{AuthenticatedSimulationAction, SimulationStore, SimulationView};
use super::simulation_tests::{create_store, source_input_for, test_authorization};

/// A published definition id is a UUID, and so is the address of a message.
const DEFINITION: &str = "5f1c2a40-0000-4000-8000-000000000001";

fn node(id: &str, kind: ProcessNodeKind) -> ProcessNode {
    ProcessNode {
        id: id.into(),
        name: format!("Step {id}"),
        kind,
        repeat: None,
        activity_io: None,
    }
}

fn input_for(model: ProcessModel) -> super::simulation::SimulationSourceInput {
    let mut input = source_input_for(model);
    input.definition_id = DEFINITION.into();
    input
}

fn authorize(store: &SimulationStore) -> AuthenticatedSimulationAction {
    test_authorization(store)
}

fn started(model: ProcessModel) -> SimulationStore {
    let mut store = create_store(input_for(model)).expect("capture the source");
    store
        .start(authorize(&store), json!({}))
        .expect("start the run");
    store
}

fn view(store: &SimulationStore) -> SimulationView {
    store.view(authorize(store)).expect("read the run")
}

fn advance(store: &mut SimulationStore) -> SimulationView {
    store.advance(authorize(store)).expect("advance the run")
}

/// Advances up to `times` steps; a finished run and a clock on its horizon accept no more.
fn advance_times(store: &mut SimulationStore, times: usize) -> SimulationView {
    let mut latest = view(store);
    for _ in 0..times {
        if status(&latest) == ProcessInstanceStatus::Completed
            || latest.clock.now_ms >= latest.clock.horizon_ms
        {
            break;
        }
        latest = advance(store);
    }
    latest
}

fn send(store: &mut SimulationStore, name: &str, key: &str) -> anyhow::Result<SimulationView> {
    store.send_message(
        authorize(store),
        name,
        key,
        json!({"value": 42}),
        None,
        None,
    )
}

fn count(view: &SimulationView, kind: &str) -> usize {
    view.events
        .iter()
        .filter(|event| event.kind == kind)
        .count()
}

fn status(view: &SimulationView) -> ProcessInstanceStatus {
    view.instance
        .as_ref()
        .expect("a started run has an instance")
        .status
        .clone()
}

fn message_catch(id: &str, key: &str) -> ProcessNode {
    node(
        id,
        ProcessNodeKind::MessageCatch {
            message_ref: "Message_1".into(),
            correlation_expression: format!("'{key}'"),
            output_mapping: BTreeMap::from([("received".into(), "outputs".into())]),
        },
    )
}

fn message_race_model() -> ProcessModel {
    let mut model = receiving_model(false, false);
    model.timer_timezone = Some("UTC".into());
    model.nodes = vec![
        model.nodes[0].clone(),
        node("Race_1", ProcessNodeKind::EventBasedGateway),
        message_catch("Catch_1", "case-1"),
        node(
            "Timer_1",
            ProcessNodeKind::TimerCatch {
                timer: ProcessTimerSpec::Duration { seconds: 2 },
            },
        ),
        node("End_1", ProcessNodeKind::End),
    ];
    model.sequence_flows = vec![
        edge("ToRace", "Start_1", "Race_1"),
        edge("ToMessage", "Race_1", "Catch_1"),
        edge("ToTimer", "Race_1", "Timer_1"),
        edge("MessageEnd", "Catch_1", "End_1"),
        edge("TimerEnd", "Timer_1", "End_1"),
    ];
    model
}

#[test]
fn a_message_with_another_correlation_key_never_reaches_the_wait() {
    let mut store = started(receiving_model(false, false));
    send(&mut store, "EvidenceReady", "case-2").expect("queue the message");
    let waiting = advance_times(&mut store, 5);
    assert_eq!(count(&waiting, "message_delivered"), 0);
    assert_eq!(waiting.subscriptions.len(), 1, "the wait is still open");
    assert_eq!(waiting.messages[0].status, ProcessMessageStatus::Pending);
    assert_eq!(status(&waiting), ProcessInstanceStatus::Waiting);
}

#[test]
fn nothing_a_message_run_does_leaves_the_private_database() {
    let mut store = started(message_race_model());
    let before = store.private_row_snapshot().expect("snapshot");
    assert_eq!(before["bpmn_messages"].len(), 0);
    send(&mut store, "EvidenceReady", "case-1").expect("queue the message");
    advance_times(&mut store, 4);
    let after = store.private_row_snapshot().expect("snapshot");
    assert_eq!(
        after["bpmn_messages"].len(),
        1,
        "the run queued its message in its own database"
    );
    assert_eq!(after["bpmn_signal_emissions"].len(), 0);
    assert!(
        after["audit_log"].is_empty(),
        "a private run keeps no audit row (it would carry the wall clock)"
    );
}

fn production_message(
    version: &tentaflow_protocol::processes::ProcessVersion,
    instance_id: &str,
) -> super::repository::PreparedMessage {
    super::repository::PreparedMessage {
        message_id: uuid::Uuid::new_v4().to_string(),
        target: tentaflow_protocol::processes::ProcessMessageTarget::Catch {
            definition_id: version.definition_id.clone(),
            instance_id: Some(instance_id.to_owned()),
            subscription_id: None,
        },
        message_name: "EvidenceReady".into(),
        correlation_key: "case-1".into(),
        payload: json!({"value": 42}),
        ttl_seconds: 120,
    }
}

#[test]
fn a_simulation_proof_does_not_open_a_production_transaction() {
    use super::messages::test_support::start_version;
    use super::repository::{self, MessageSelection, SimulatedDelivery};
    use super::runtime::test_support::{publish_model, stamp, Fixture};
    use super::runtime::RuntimeIdSourceHandle;
    use super::simulation::{PrivateSimulationMode, SimulationDatabase, SimulationIdSource};

    // A proof minted on a private database…
    let private = SimulationDatabase::open()
        .expect("private database")
        .into_connection_for_test();
    let mode =
        PrivateSimulationMode::prove_for_test(&private).expect("a private database proves itself");
    let ids: RuntimeIdSourceHandle = std::rc::Rc::new(std::cell::RefCell::new(
        SimulationIdSource::new(&"a".repeat(64)).unwrap(),
    ));
    let finish = |_: &mut repository::RuntimePlan| -> anyhow::Result<()> { Ok(()) };
    let simulated = SimulatedDelivery {
        mode,
        ids,
        finish_plan: &finish,
        receipt_event_id: uuid::Uuid::new_v4().to_string(),
    };

    // …is refused by every writer when it meets a production transaction.
    let model = receiving_model(false, false);
    let production = Fixture::new();
    let version = publish_model(&production, &model);
    let instance = start_version(&production, &version);
    let now = chrono::Utc::now().timestamp_millis();
    repository::send_message(
        &production.db,
        &production.owner,
        &stamp("proof"),
        &production_message(&version, &instance.instance_id),
        now,
    )
    .expect("production send");
    let candidate = repository::due_messages(&production.db, now + 1, 32)
        .unwrap()
        .remove(0);
    let MessageSelection::Ready(snapshot) =
        repository::message_snapshot(&production.db, &candidate).unwrap()
    else {
        panic!("a deliverable production message")
    };
    let mut connection = production.db.write().unwrap();
    let tx = connection.transaction().unwrap();
    let refusal = |error: anyhow::Error| format!("{error:#}");
    assert!(refusal(
        repository::deliver_message_in_tx(&tx, &snapshot, None, now, &|| Ok(now), Some(&simulated))
            .expect_err("delivery")
    )
    .contains("private simulation database"));
    assert!(refusal(
        repository::record_message_failed_in_tx(
            &tx,
            &candidate,
            "x",
            now,
            &|| Ok(now),
            Some(&simulated)
        )
        .err()
        .expect("failure record")
    )
    .contains("private simulation database"));
    assert!(refusal(
        repository::simulation_deliver_signal_on(&tx, &simulated, "receipt", now)
            .err()
            .expect("signal")
    )
    .contains("private simulation database"));
}

// The timer event is inserted in front of the plan, so every fact that names a
// plan event by position has to move with it. A boundary timer plan can carry
// an activity IO input capture or failure, and a result with its disposition,
// from a Script handler that runs inside the same plan. It cannot carry a
// continuation fact: those are written when a person approves a verification,
// never by a timer firing. Return failures of a nested scope and the repetition
// capacity or aggregate indexes need a sub-process or a repeated step on the
// handler path and are covered by their own shift only by inspection.
