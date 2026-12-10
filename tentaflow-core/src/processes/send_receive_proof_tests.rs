// ============ File: send_receive_proof_tests.rs - Full-table provenance controls for durable SendTask and ReceiveTask ============

use super::call_tests::transition_rows;
use super::messages::test_support::*;
use super::repository::self;
use super::runtime::{self, test_support::*};
use serde_json::json;
use uuid::Uuid;

#[test]
fn send_task_rejects_omitted_or_forged_admission_before_canonical_commit() {
    let fixture = Fixture::new();
    let receiving = publish_model(&fixture, &super::send_receive_tests::receive_model());
    let receiver = start_version(&fixture, &receiving);
    let source = publish_model(&fixture,
        &super::send_receive_tests::send_model(&receiving.definition_id, &receiver.instance_id));
    let instance_id = Uuid::new_v4().to_string();
    let command = stamp("send-source-proof");
    let vars = serde_json::to_value(&source.model.variables).unwrap();
    let at_ms = chrono::Utc::now().timestamp_millis();
    let plan = runtime::plan_start(&source.model, &source.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&source.model), &instance_id, &fixture.owner,
        &source.definition_id, source.version, vars.clone(), runtime::StartCause::Manual,
        at_ms, manual_input(&command), None).unwrap();
    assert_eq!(plan.create_messages.len(), 1);
    let before = transition_rows(&fixture);
    let mut omitted = plan.clone();
    omitted.events.iter_mut().find(|event| event.kind == "send_task_admitted")
        .unwrap().kind = "node_completed".into();
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&omitted), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut forged = plan.clone();
    forged.create_messages[0].message.payload = json!({"value":43});
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&forged), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut wrong_target = plan.clone();
    wrong_target.create_messages[0].message.target = catch_target(&receiving,
        Some(&Uuid::new_v4().to_string()), Some(&receiver.subscriptions[0].subscription_id));
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&wrong_target), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut wrong_ttl = plan.clone();
    wrong_ttl.create_messages[0].message.ttl_seconds += 1;
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&wrong_ttl), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut wrong_event = plan.clone();
    wrong_event.create_messages[0].source_event_index = plan.events.len() - 1;
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&wrong_event), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut foreign = plan.clone();
    foreign.create_messages[0].source_activation_id = Uuid::new_v4().to_string();
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&foreign), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut duplicate = plan.clone();
    duplicate.events.push(plan.events.iter().find(|event| event.kind == "send_task_admitted")
        .unwrap().clone());
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&duplicate), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    let mut extra_successor = plan.clone();
    let direct = plan.create_tokens.iter().find(|token|
        token.node_id == "End_1").unwrap().clone();
    let source_id = plan.token_sources.get(&direct.token_id).unwrap().clone();
    let mut extra = direct;
    extra.token_id = Uuid::new_v4().to_string();
    extra_successor.token_sources.insert(extra.token_id.clone(), source_id);
    extra_successor.create_tokens.push(extra);
    assert!(repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&extra_successor), at_ms).is_err());
    assert_eq!(transition_rows(&fixture), before);
    repository::start_instance(&fixture.db, &fixture.owner, &command,
        &instance_id, &source.definition_id, source.version, &vars, None, None, repository::ProcessPlanInput::Supplied(&plan), at_ms).unwrap();
    assert_ne!(transition_rows(&fixture), before);
}

