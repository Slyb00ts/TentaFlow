// ===== File: block_task_tests.rs - Service tasks that run one Flow Builder block =====

use std::collections::BTreeMap;

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityVerification, ProcessModel, ProcessNodeKind, ServiceImplementation, ServiceImplementationKind};

use super::blocks::block_pin;
use super::repository::self;
use super::runtime::test_support::*;
use super::tool_task_tests::{invocation, run};

fn block(node_type: &str, config: Value) -> ServiceImplementation {
    ServiceImplementation::Block {
        node_type: node_type.into(),
        config,
    }
}

fn block_model(
    implementation: ServiceImplementation,
    payload: &str,
    result_expression: Option<&str>,
) -> ProcessModel {
    let mut model = service_model(
        "",
        ActivityVerification::Condition {
            expression: "true".into(),
        },
    );
    let node = model
        .nodes
        .iter_mut()
        .find(|node| node.id == "Service")
        .unwrap();
    node.kind = ProcessNodeKind::ServiceTask {
        retry: None,
        flow_id: String::new(),
        input_mapping: BTreeMap::from([("payload".into(), payload.into())]),
        output_mapping: BTreeMap::from([("answer".into(), "outputs.payload".into())]),
        verification: ActivityVerification::Condition {
            expression: "true".into(),
        },
        timeout_seconds: 10,
        result_expression: result_expression.map(str::to_owned),
        implementation,
    };
    model
}

#[test]
fn blocks_outside_the_allow_list_are_refused_when_saving_and_when_pinning() {
    let fixture = Fixture::new();
    for node_type in ["exec_command", "agent", "subflow", "stt", "bus_publish"] {
        let model = block_model(block(node_type, json!({})), "\"x\"", None);
        let saved = super::model::validate_model(&model).unwrap_err();
        assert!(
            format!("{saved:#}").contains("cannot be run as a service task"),
            "{node_type}: {saved:#}"
        );
        // Pinning does not trust that the model was validated.
        let pinned = crate::dispatch::processes::pin_service_snapshots(
            fixture.dispatcher(),
            &fixture.owner,
            &model,
        );
        assert!(pinned.is_err(), "{node_type} must not pin");
    }
    let tools = block_model(
        block("llm", json!({"model": "m", "tools": ["x"]})),
        "\"x\"",
        None,
    );
    assert!(super::model::validate_model(&tools).is_err());
}

#[test]
fn block_pin_snapshots_name_their_kind_and_old_pins_keep_their_bytes() {
    let (graph, sha256) = block_pin("pii_filter", &json!({})).unwrap();
    let pinned = repository::PinnedServiceSnapshot {
        info: tentaflow_protocol::processes::PinnedFlowInfo {
            node_id: "Service".into(),
            flow_id: "block:pii_filter".into(),
            source_version: 0,
            graph_sha256: sha256,
        },
        graph_json: graph,
        role: Default::default(),
        implementation_kind: ServiceImplementationKind::Block,
    };
    let value = serde_json::to_value(&pinned).unwrap();
    assert_eq!(value["implementation_kind"], "block");
    assert_eq!(
        serde_json::from_value::<repository::PinnedServiceSnapshot>(value)
            .unwrap()
            .implementation_kind,
        ServiceImplementationKind::Block
    );
    // The pins B3.1 published still read and write exactly as they did.
    let tool = json!({
        "info": {"node_id": "Service", "flow_id": "tool:a-1/t", "source_version": 0,
                 "graph_sha256": "a".repeat(64)},
        "graph_json": "{}", "implementation_kind": "addon_tool"
    });
    let parsed: repository::PinnedServiceSnapshot = serde_json::from_value(tool.clone()).unwrap();
    assert_eq!(
        parsed.implementation_kind,
        ServiceImplementationKind::AddonTool
    );
    assert_eq!(serde_json::to_value(&parsed).unwrap(), tool);
}

fn llm_task(model: &str) -> ProcessModel {
    block_model(block("llm", json!({ "model": model })), "\"hi\"", None)
}

fn ai_event_rows(fixture: &Fixture) -> i64 {
    fixture
        .db
        .read()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM compliance_ai_events", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn deny_model(fixture: &Fixture, model: &str, user_id: &str) {
    crate::db::repository::resource_permissions::set(
        &fixture.db,
        "model",
        model,
        "user",
        user_id,
        "deny",
    )
    .unwrap();
}

#[test]
fn a_model_the_initiator_may_not_use_cannot_be_pinned() {
    let fixture = Fixture::new();
    deny_model(&fixture, "secret-model", &fixture.owner.user_id);
    let refused = crate::dispatch::processes::pin_service_snapshots(
        fixture.dispatcher(),
        &fixture.owner,
        &llm_task("secret-model"),
    )
    .unwrap_err();
    assert_eq!(
        refused.code,
        tentaflow_protocol::ProtocolErrorCode::PolicyDenied
    );
    // The refusal reads like every other one: it does not say the model exists.
    let missing_org = repository::ProcessActor {
        org_id: "organization-that-does-not-exist".into(),
        user_id: fixture.owner.user_id.clone(),
    };
    let other = crate::dispatch::processes::pin_service_snapshots(
        fixture.dispatcher(),
        &missing_org,
        &llm_task("anything"),
    )
    .unwrap_err();
    assert_eq!(refused.message, other.message);
    // Another person, and another model, are not affected.
    for (actor, model) in [
        (&fixture.participant, "secret-model"),
        (&fixture.owner, "open-model"),
    ] {
        crate::dispatch::processes::pin_service_snapshots(
            fixture.dispatcher(),
            actor,
            &llm_task(model),
        )
        .unwrap_or_else(|error| panic!("{model} must pin: {}", error.message));
    }
}

#[tokio::test]
async fn a_spent_token_quota_stops_the_job_before_the_boundary() {
    let fixture = Fixture::new();
    let started = start_model(&fixture, &llm_task("quota-model"));
    crate::db::repository::create_token_quota(
        &fixture.db,
        &crate::db::models::NewTokenQuota {
            org_id: crate::services::org::DEFAULT_ORG_ID,
            scope_type: "org",
            subject_id: None,
            model_id: None,
            period: "daily",
            max_total_tokens: 0,
            is_active: true,
        },
    )
    .unwrap();
    let claimed = run(&fixture, "quota-worker").await;
    let current =
        repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None).unwrap();
    assert_eq!(current.incidents[0].code, "TOKEN_QUOTA_EXCEEDED");
    assert_eq!(
        invocation(&fixture, &claimed.job.job_id).2,
        "proved_no_effect"
    );
    assert_eq!(ai_event_rows(&fixture), 0);
}

