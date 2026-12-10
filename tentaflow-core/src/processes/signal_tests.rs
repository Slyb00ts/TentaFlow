// ============ File: signal_tests.rs - File-backed signal admission and recipient lifecycle ============

use super::messages::{self, test_support::start_version};
use super::repository;
use super::runtime::{
    self,
    test_support::{edge, manual_input, publish_model, stamp, Fixture},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use tentaflow_protocol::processes::{
    ProcessInstance, ProcessInstancePageRequest, ProcessInstanceStatus, ProcessNode,
    ProcessNodeKind, ProcessPageSpec, ProcessSignalDeclaration, ProcessSubscriptionKind,
    ProcessSubscriptionStatus, ProcessVersion,
};
use uuid::Uuid;

pub(super) fn signal_catch_model() -> tentaflow_protocol::processes::ProcessModel {
    let mut model = super::model::starter_model();
    model.target_namespace = Some("urn:orders".into());
    model.signals.push(ProcessSignalDeclaration {
        signal_id: "Signal_1".into(),
        namespace_uri: "urn:orders".into(),
        name: "Order changed".into(),
    });
    model
        .variables
        .insert("received".into(), serde_json::Value::Null);
    model.nodes.insert(
        1,
        ProcessNode {
            id: "Catch_1".into(),
            name: "Wait for order change".into(),
            kind: ProcessNodeKind::SignalCatch {
                signal_ref: "Signal_1".into(),
                output_mapping: BTreeMap::from([("received".into(), "outputs".into())]),
            },
            repeat: None,
            activity_io: None,
        },
    );
    model.sequence_flows = vec![
        edge("ToCatch", "Start_1", "Catch_1"),
        edge("CatchEnd", "Catch_1", "End_1"),
    ];
    model
}

pub(super) fn signal_throw_model() -> tentaflow_protocol::processes::ProcessModel {
    let mut model = super::model::starter_model();
    model.target_namespace = Some("urn:orders".into());
    model.signals.push(ProcessSignalDeclaration {
        signal_id: "Signal_1".into(),
        namespace_uri: "urn:orders".into(),
        name: "Order changed".into(),
    });
    model
        .variables
        .insert("payload".into(), json!({"business_key":"PO-7"}));
    model.nodes.insert(
        1,
        ProcessNode {
            id: "Throw_1".into(),
            name: "Announce change".into(),
            kind: ProcessNodeKind::SignalThrow {
                signal_ref: "Signal_1".into(),
                payload_expression: "vars.payload".into(),
                ttl_seconds: 3600,
            },
            repeat: None,
            activity_io: None,
        },
    );
    model.sequence_flows = vec![
        edge("ToThrow", "Start_1", "Throw_1"),
        edge("ThrowEnd", "Throw_1", "End_1"),
    ];
    model
}

pub(super) fn parallel_signal_catches(
    branches: usize,
) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = signal_catch_model();
    model.nodes.retain(|node| node.id != "Catch_1");
    model.nodes.push(ProcessNode {
        id: "Split".into(),
        name: "Open signal waits".into(),
        kind: ProcessNodeKind::ParallelGateway,
        repeat: None,
        activity_io: None,
    });
    model.nodes.push(ProcessNode {
        id: "Join".into(),
        name: "Join received signals".into(),
        kind: ProcessNodeKind::ParallelGateway,
        repeat: None,
        activity_io: None,
    });
    model.sequence_flows = vec![
        edge("StartSplit", "Start_1", "Split"),
        edge("JoinEnd", "Join", "End_1"),
    ];
    for ordinal in 0..branches {
        let id = format!("Catch_{ordinal}");
        model.nodes.push(ProcessNode {
            id: id.clone(),
            name: format!("Signal wait {ordinal}"),
            kind: ProcessNodeKind::SignalCatch {
                signal_ref: "Signal_1".into(),
                output_mapping: BTreeMap::new(),
            },
            repeat: None,
            activity_io: None,
        });
        model
            .sequence_flows
            .push(edge(&format!("Split_{ordinal}"), "Split", &id));
        model
            .sequence_flows
            .push(edge(&format!("Join_{ordinal}"), &id, "Join"));
    }
    model
}

fn start_for_actor(
    fixture: &Fixture,
    actor: &repository::ProcessActor,
    version: &ProcessVersion,
    canonical: bool,
) -> anyhow::Result<ProcessInstance> {
    let instance_id = Uuid::new_v4().to_string();
    let variables = serde_json::to_value(&version.model.variables).unwrap();
    let command = stamp("start signal model");
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = (!canonical)
        .then(|| {
            runtime::plan_start(
                &version.model, &version.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&version.model),
                &instance_id,
                actor,
                &version.definition_id,
                version.version,
                variables.clone(),
                runtime::StartCause::Manual,
                at_ms,
                manual_input(&command),
                None,
            )
        })
        .transpose()?;
    let input = plan.as_ref().map_or(
        repository::ProcessPlanInput::Canonical,
        repository::ProcessPlanInput::Supplied,
    );
    repository::start_instance(
        &fixture.db,
        actor,
        &command,
        &instance_id,
        &version.definition_id,
        version.version,
        &variables, None, None,
        input,
        at_ms,
    )
}

fn assert_signal_subscription_pages(
    pool: &crate::db::DbPool,
    actor: &repository::ProcessActor,
    instance: &ProcessInstance,
    expected: u32,
    status: ProcessSubscriptionStatus,
) {
    let first = &instance.pages.as_ref().unwrap().subscriptions;
    assert_eq!(first.offset, 0);
    assert_eq!(first.total, expected);
    assert_eq!(instance.subscriptions.len(), expected.min(20) as usize);
    let mut request = ProcessInstancePageRequest {
        user_tasks: None,
        incidents: None,
        timers: None,
        subscriptions: Some(ProcessPageSpec {
            offset: 0,
            limit: 20,
        }),
        event_races: None,
        outgoing_messages: None,
        selected_user_task_id: None,
        selected_incident_id: None,
        scopes: None,
        calls: None,
        repetition_groups: None,
        repetition_occurrences: None,
        selected_repetition_group_id: None,
        selected_repetition_occurrence_id: None,
        selected_repetition_value: None,
    };
    let mut seen = BTreeSet::new();
    let mut next = Some(0);
    while let Some(offset) = next {
        request.subscriptions.as_mut().unwrap().offset = offset;
        let page =
            repository::get_instance(pool, actor, &instance.instance_id, Some(&request)).unwrap();
        assert_eq!(page.status, instance.status);
        let info = &page.pages.as_ref().unwrap().subscriptions;
        assert_eq!(info.offset, offset);
        assert_eq!(info.total, expected);
        assert!(!page.subscriptions.is_empty());
        assert!(page.subscriptions.len() <= 20);
        for subscription in &page.subscriptions {
            assert_eq!(subscription.kind, ProcessSubscriptionKind::SignalCatch);
            assert_eq!(subscription.status, status);
            assert!(seen.insert(subscription.subscription_id.clone()));
        }
        let following = offset + u32::try_from(page.subscriptions.len()).unwrap();
        assert_eq!(
            info.next_offset,
            (following < expected).then_some(following)
        );
        assert_eq!(info.has_more, info.next_offset.is_some());
        next = info.next_offset;
    }
    assert_eq!(seen.len(), expected as usize);
}

#[test]
fn same_local_signal_id_and_display_name_in_another_namespace_are_not_recipients() {
    let fixture = Fixture::new();
    let mut foreign = signal_catch_model();
    foreign.target_namespace = Some("urn:other-orders".into());
    foreign.signals[0].namespace_uri = "urn:other-orders".into();
    let foreign_version = publish_model(&fixture, &foreign);
    let recipient = start_version(&fixture, &foreign_version);
    let sender_version = publish_model(&fixture, &signal_throw_model());
    let sender = start_version(&fixture, &sender_version);
    assert_eq!(sender.status, ProcessInstanceStatus::Completed);
    let drained = messages::drain_pending(&fixture.db, chrono::Utc::now().timestamp_millis() + 10);
    drained.completion.unwrap();
    assert_eq!(drained.delivered, 0);
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let recipient =
        repository::get_instance(&reopened, &fixture.owner, &recipient.instance_id, None).unwrap();
    assert_eq!(recipient.status, ProcessInstanceStatus::Waiting);
    assert_eq!(
        recipient.subscriptions[0].status,
        ProcessSubscriptionStatus::Open
    );
    assert_eq!(
        repository::list_events(&reopened, &fixture.owner, &recipient.instance_id, 0, 200)
            .unwrap()
            .0
            .iter()
            .filter(|event| event.kind == "signal_received")
            .count(),
        0
    );
}

#[test]
fn signal_sixty_five_real_eligible_catches_park_the_canonical_source_without_an_emission() {
    let fixture = Fixture::new();
    let version = publish_model(&fixture, &parallel_signal_catches(65));
    let recipient = start_version(&fixture, &version);
    assert_eq!(recipient.status, ProcessInstanceStatus::Waiting);
    assert_signal_subscription_pages(
        &fixture.db,
        &fixture.owner,
        &recipient,
        65,
        ProcessSubscriptionStatus::Open,
    );
    let (open, distinct): (i64, i64) = fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*),COUNT(DISTINCT subscription_id) FROM bpmn_event_subscriptions \
         WHERE instance_id=?1 AND kind='signal_catch' AND status='open'",
            [&recipient.instance_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((open, distinct), (65, 65));
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let persisted =
        repository::get_instance(&reopened, &fixture.owner, &recipient.instance_id, None).unwrap();
    assert_signal_subscription_pages(
        &reopened,
        &fixture.owner,
        &persisted,
        65,
        ProcessSubscriptionStatus::Open,
    );
    let source_version = publish_model(&fixture, &signal_throw_model());
    let source = start_for_actor(&fixture, &fixture.owner, &source_version, true).unwrap();
    assert_eq!(source.status, ProcessInstanceStatus::Incident);
    assert_eq!(source.incidents.len(), 1);
    assert_eq!(source.incidents[0].code, "SIGNAL_RECIPIENT_LIMIT");
    assert_eq!(source.incidents[0].node_id.as_deref(), Some("Throw_1"));
    assert!(!source.incidents[0].can_retry);
    assert_eq!(source.active_node_ids, vec!["Throw_1".to_string()]);
    let (emissions, receipts): (i64, i64) = fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT (SELECT COUNT(*) FROM bpmn_signal_emissions WHERE source_instance_id=?1),\
            (SELECT COUNT(*) FROM bpmn_signal_receipts)",
            [&source.instance_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((emissions, receipts), (0, 0));
    let events = repository::list_events(&fixture.db, &fixture.owner, &source.instance_id, 0, 200)
        .unwrap()
        .0;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "signal_admitted")
            .count(),
        0
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |event| event.kind == "incident" && event.data["code"] == "SIGNAL_RECIPIENT_LIMIT"
            )
            .count(),
        1
    );
    let source_reopened =
        repository::get_instance(&reopened, &fixture.owner, &source.instance_id, None).unwrap();
    assert_eq!(source_reopened.status, ProcessInstanceStatus::Incident);
    assert_eq!(source_reopened.incidents[0].code, "SIGNAL_RECIPIENT_LIMIT");
}

