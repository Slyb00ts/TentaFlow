// ============ File: signal_proof_tests.rs - Durable signal source and receipt provenance controls ============

use super::call_tests::transition_rows;
use super::messages::test_support::start_version;
use super::repository::self;
use super::runtime::{self, test_support::*};
use serde_json::json;
use tentaflow_protocol::processes::ProcessSubscriptionStatus;
use uuid::Uuid;

pub(super) fn all_transition_rows(fixture: &Fixture) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    let mut rows = transition_rows(fixture);
    let conn = fixture.db.read().unwrap();
    for table in ["bpmn_signal_emissions", "bpmn_signal_receipts"] {
        rows.push(super::call_pin_tests::table_rows(&conn, table, "rowid"));
    }
    rows
}

#[test]
fn signal_admission_rejects_forged_source_payload_and_successors_before_real_commit() {
    let fixture = Fixture::new();
    let receiver_version = publish_model(&fixture, &super::signal_tests::signal_catch_model());
    let receiver = start_version(&fixture, &receiver_version);
    let version = publish_model(&fixture, &super::signal_tests::signal_throw_model());
    let instance_id = Uuid::new_v4().to_string();
    let command = stamp("signal-admission-proof");
    let variables = serde_json::to_value(&version.model.variables).unwrap();
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = runtime::plan_start(
        &version.model, &version.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&version.model),
        &instance_id,
        &fixture.owner,
        &version.definition_id,
        version.version,
        variables.clone(),
        runtime::StartCause::Manual,
        at_ms,
        manual_input(&command),
        None,
    )
    .unwrap();
    assert_eq!(plan.create_signals.len(), 1);
    let admitted = plan
        .events
        .iter()
        .position(|event| event.kind == "signal_admitted")
        .unwrap();
    let before = all_transition_rows(&fixture);
    let mut mutants = Vec::new();

    let mut omitted = plan.clone();
    omitted.events[admitted].kind = "node_completed".into();
    mutants.push(omitted);
    let mut extra = plan.clone();
    extra.events.push(extra.events[admitted].clone());
    mutants.push(extra);
    let mut wrong_source = plan.clone();
    wrong_source
        .event_sources
        .insert(admitted, Uuid::new_v4().to_string());
    mutants.push(wrong_source);
    let mut no_source = plan.clone();
    no_source.event_sources.remove(&admitted);
    mutants.push(no_source);
    let mut wrong_event_id = plan.clone();
    wrong_event_id
        .event_ids
        .insert(admitted, "not-a-uuid".into());
    mutants.push(wrong_event_id);
    let mut no_event_id = plan.clone();
    no_event_id.event_ids.remove(&admitted);
    mutants.push(no_event_id);
    let mut wrong_identity = plan.clone();
    wrong_identity.events[admitted].data["signal_id"] = json!(Uuid::new_v4().to_string());
    mutants.push(wrong_identity);
    let mut wrong_namespace = plan.clone();
    wrong_namespace.events[admitted].data["signal_namespace_uri"] = json!("urn:foreign");
    mutants.push(wrong_namespace);
    let mut wrong_payload = plan.clone();
    wrong_payload.create_signals[0].payload = json!({"business_key":"forged"});
    mutants.push(wrong_payload);
    let mut wrong_ttl = plan.clone();
    wrong_ttl.create_signals[0].ttl_seconds += 1;
    mutants.push(wrong_ttl);
    let mut wrong_index = plan.clone();
    wrong_index.create_signals[0].source_event_index = 0;
    mutants.push(wrong_index);
    let mut duplicate_emission = plan.clone();
    duplicate_emission
        .create_signals
        .push(plan.create_signals[0].clone());
    mutants.push(duplicate_emission);
    let mut no_emission = plan.clone();
    no_emission.create_signals.clear();
    mutants.push(no_emission);
    let mut wrong_successor = plan.clone();
    let outgoing = wrong_successor
        .create_tokens
        .iter_mut()
        .find(|token| token.node_id == "End_1")
        .unwrap();
    outgoing.arrival_edge_id = Some("wrong-edge".into());
    mutants.push(wrong_successor);
    for (ordinal, mutant) in mutants.into_iter().enumerate() {
        let error = repository::start_instance(
            &fixture.db,
            &fixture.owner,
            &command,
            &instance_id,
            &version.definition_id,
            version.version,
            &variables, None, None,
            repository::ProcessPlanInput::Supplied(&mutant),
            at_ms,
        )
        .unwrap_err();
        assert_eq!(
            all_transition_rows(&fixture),
            before,
            "forged admission {ordinal} changed durable rows: {error:#}"
        );
    }
    repository::start_instance(
        &fixture.db,
        &fixture.owner,
        &command,
        &instance_id,
        &version.definition_id,
        version.version,
        &variables, None, None,
        repository::ProcessPlanInput::Supplied(&plan),
        at_ms,
    )
    .unwrap();
    assert_ne!(all_transition_rows(&fixture), before);
    let conn = fixture.db.read().unwrap();
    let (receipts, ordinal): (u32, u32) = conn
        .query_row(
            "SELECT COUNT(*),MIN(recipient_ordinal) FROM bpmn_signal_receipts WHERE signal_id=?1",
            [&plan.create_signals[0].signal_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((receipts, ordinal), (1, 0));
    drop(conn);
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let committed = all_transition_rows(&fixture);
    repository::start_instance(
        &reopened,
        &fixture.owner,
        &command,
        &instance_id,
        &version.definition_id,
        version.version,
        &variables, None, None,
        repository::ProcessPlanInput::Supplied(&plan),
        at_ms,
    )
    .unwrap();
    assert_eq!(all_transition_rows(&fixture), committed);
    assert_eq!(
        repository::get_instance(&reopened, &fixture.owner, &receiver.instance_id, None)
            .unwrap()
            .subscriptions[0]
            .status,
        ProcessSubscriptionStatus::Open
    );
}

#[test]
fn factual_signal_claim_revocation_settles_denied_without_delivery() {
    let fixture = Fixture::new();
    let receiver_version = publish_model(&fixture, &super::signal_tests::signal_catch_model());
    let receiver = start_version(&fixture, &receiver_version);
    let source_version = publish_model(&fixture, &super::signal_tests::signal_throw_model());
    let source = start_version(&fixture, &source_version);
    let receipt_id: String = fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT r.receipt_id FROM bpmn_signal_receipts r
         JOIN bpmn_signal_emissions e ON e.signal_id=r.signal_id
         WHERE e.source_instance_id=?1",
            [&source.instance_id],
            |row| row.get(0),
        )
        .unwrap();
    let at_ms = chrono::Utc::now().timestamp_millis() + 10;
    let claim = repository::claim_signal_receipt(&fixture.db, &receipt_id, at_ms)
        .unwrap()
        .unwrap();
    assert!(crate::services::org::repo::remove_membership(
        &fixture.db,
        &fixture.owner.org_id,
        &fixture.owner.user_id,
        None,
    )
    .unwrap());
    let before = all_transition_rows(&fixture);
    assert!(repository::deliver_signal_receipt(
        &fixture.db,
        &claim,
        repository::ProcessPlanInput::Canonical,
        at_ms
    )
    .unwrap()
    .is_none());
    let conn = fixture.db.read().unwrap();
    let (status, reason): (String, String) = conn
        .query_row(
            "SELECT status,terminal_reason FROM bpmn_signal_receipts WHERE receipt_id=?1",
            [&receipt_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (status.as_str(), reason.as_str()),
        ("denied", "recipient_access_revoked")
    );
    let received: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM bpmn_events WHERE instance_id=?1 AND kind='signal_received'",
            [&receiver.instance_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(received, 0);
    drop(conn);
    assert_ne!(all_transition_rows(&fixture), before);
    let committed = all_transition_rows(&fixture);
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    assert!(repository::deliver_signal_receipt(
        &reopened,
        &claim,
        repository::ProcessPlanInput::Canonical,
        at_ms
    )
    .unwrap()
    .is_none());
    assert_eq!(all_transition_rows(&fixture), committed);
}

