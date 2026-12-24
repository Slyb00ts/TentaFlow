// ===== File: block_task_tests.rs - Service tasks that run one Flow Builder block =====

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityVerification, ProcessModel, ProcessNodeKind, ServiceImplementation, ServiceImplementationKind};

use super::blocks::block_pin;
use super::repository::self;
use super::runtime::test_support::*;
use super::tool_task_tests::{invocation, run};
use crate::external_services::{testing, ExternalServices};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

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


// ----- calling an external service -----

/// The services of a node that has just started, over the fixture's database.
fn services_after_start(fixture: &Fixture) -> Arc<ExternalServices> {
    let services = testing::over(fixture.db.clone());
    fixture.dispatcher().set_external_services(services.clone());
    services
}

fn service_task(fixture: &Fixture, address: &str, settings: Value) -> ProcessModel {
    let services = services_after_start(fixture);
    task_calling(fixture, &services, testing::form(address), settings)
}

fn task_calling(
    fixture: &Fixture,
    services: &ExternalServices,
    mut form: tentaflow_protocol::ExternalServiceForm,
    settings: Value,
) -> ProcessModel {
    form.callback_base_url = "https://flow.example.com".into();
    let id = testing::add(services, form, None, Some(&fixture.owner.user_id));
    let mut config = json!({"service_id": id, "method": "POST"});
    config.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
    block_model(block("external_service", config), "\"x\"", None)
}

fn instance(fixture: &Fixture, id: &str) -> tentaflow_protocol::processes::ProcessInstance {
    repository::get_instance(&fixture.db, &fixture.owner, id, None).unwrap()
}

/// Finishes the step whose result has arrived, as the process worker does.
async fn finish_answered(fixture: &Fixture, job_id: &str) {
    let claimed = super::external_step::reclaim_answered(&fixture.db, job_id, super::jobs::now_ms())
        .unwrap()
        .expect("the step has its result");
    let worker = claimed.job.worker_id.clone().unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    super::jobs::execute_claimed(&fixture.db, fixture.dispatcher(), &worker, claimed, stop)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_step_keeps_waiting_for_its_service_across_a_restart() {
    let server = MockServer::start().await;
    let address = Arc::new(parking_lot::Mutex::new(String::new()));
    let seen = address.clone();
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            *seen.lock() = body["reply_to"].as_str().unwrap().to_string();
            ResponseTemplate::new(202)
        })
        .expect(1)
        .mount(&server)
        .await;
    let fixture = Fixture::new();
    let started = start_model(&fixture, &service_task(&fixture, &server.uri(), json!({
        "wait": "callback", "wait_limit_secs": 86400,
        "body_mode": "fields", "body_fields": {"reply_to": "callback_url"}
    })));
    let claimed = run(&fixture, "first-worker").await;
    let job_id = &claimed.job.job_id;
    assert_eq!(invocation(&fixture, job_id).2, "may_have_executed");

    let services = services_after_start(&fixture);
    let now = super::jobs::now_ms();
    let recovered = repository::recover_jobs(&fixture.db, None, now, &repository::no_tool_authority);
    assert_eq!(recovered.unwrap(), 0, "a wait is no unclear outcome");
    assert!(instance(&fixture, &started.instance_id).incidents.is_empty());
    assert!(super::external_step::reclaim_answered(&fixture.db, job_id, now).unwrap().is_none());

    let token = address.lock().rsplit('/').next().unwrap().to_string();
    let stored: String = fixture.db.read().unwrap()
        .query_row("SELECT callback_token_hash FROM external_waits", [], |row| row.get(0))
        .unwrap();
    assert_ne!(stored, token);
    assert!(services.accept_callback(&token, br#"{"result": 8}"#, "application/json").unwrap());
    assert!(!services.accept_callback(&token, br#"{"result": 9}"#, "application/json").unwrap());
    finish_answered(&fixture, job_id).await;
    let current = instance(&fixture, &started.instance_id);
    assert_eq!(current.variables["answer"], json!({"result": 8}));
    assert!(super::external_step::reclaim_answered(&fixture.db, job_id, now).unwrap().is_none());
}

/// The envelope is kept as it came and read when the step is finished, also by
/// a node that has just started.
#[tokio::test]
async fn a_step_reads_the_late_answer_of_a_soap_service() {
    for (related, expected) in [(true, "12"), (false, "another question")] {
        let server = MockServer::start().await;
        let asked = Arc::new(parking_lot::Mutex::new(String::new()));
        let seen = asked.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                *seen.lock() = String::from_utf8(request.body.clone()).unwrap();
                ResponseTemplate::new(202)
            })
            .expect(1)
            .mount(&server)
            .await;
        let fixture = Fixture::new();
        let services = services_after_start(&fixture);
        let form = testing::soap_form(&services, &server.uri(), "wcf/service.wsdl");
        let settings = json!({
            "method": "GET", "soap_operation": "Zlec", "wait": "callback", "wait_limit_secs": 60,
            "body_mode": "fields", "body_fields": {"zlecenie.Pilne": "true"}
        });
        let model = task_calling(&fixture, &services, form, settings);
        let started = start_model(&fixture, &model);
        let claimed = run(&fixture, "worker").await;
        assert!(instance(&fixture, &started.instance_id).incidents.is_empty());

        let services = services_after_start(&fixture);
        let asked = asked.lock().clone();
        let inside = |name: &str| {
            let after = asked.split_once(&format!("<wsa:{name}>")).unwrap().1;
            after.split_once("</").unwrap().0.to_string()
        };
        let reply_to = asked.split_once("<wsa:ReplyTo>").unwrap().1;
        let token = reply_to.split_once("</").unwrap().0.rsplit('/').next().unwrap();
        let id = if related { inside("MessageID") } else { "urn:uuid:0".into() };
        let late = format!(
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Header>\
             <RelatesTo xmlns=\"http://www.w3.org/2005/08/addressing\">{id}</RelatesTo></s:Header>\
             <s:Body><ZlecResponse xmlns=\"http://lab.example/badania\"><ZlecResult>12</ZlecResult>\
             </ZlecResponse></s:Body></s:Envelope>"
        );
        assert!(services.accept_callback(token, late.as_bytes(), "text/xml").unwrap());
        finish_answered(&fixture, &claimed.job.job_id).await;
        let current = instance(&fixture, &started.instance_id);
        if related {
            assert_eq!(current.variables["answer"]["ZlecResult"].to_string(), expected);
        } else {
            assert!(current.incidents[0].message.contains(expected));
        }
    }
}

#[tokio::test]
async fn a_step_asks_for_its_result_and_gives_up_at_its_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"id": 7})))
        .mount(&server)
        .await;
    Mock::given(path("/ready/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "done", "n": 8})))
        .mount(&server)
        .await;
    Mock::given(path("/never/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "running"})))
        .mount(&server)
        .await;
    for (at, limit) in [("/ready/{id}", 60), ("/never/{id}", 1)] {
        let fixture = Fixture::new();
        let started = start_model(&fixture, &service_task(&fixture, &server.uri(), json!({
            "wait": "poll", "poll_every_secs": 1, "poll_path": at, "wait_limit_secs": limit
        })));
        let claimed = run(&fixture, "worker").await;
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let services = fixture.dispatcher().external_services().unwrap();
        super::external_step::check_waits(&fixture.db, &services).await;
        finish_answered(&fixture, &claimed.job.job_id).await;
        let current = instance(&fixture, &started.instance_id);
        if limit == 60 {
            assert_eq!(current.variables["answer"]["n"], 8);
        } else {
            assert_eq!(current.incidents[0].code, "FLOW_ERROR");
            assert!(current.incidents[0].message.contains("waiting limit"));
        }
    }
}

/// Nobody can tell whether the service did what it was asked, so a person decides
/// and nothing is sent again; a clear answer never ends that way.
#[tokio::test]
async fn an_unclear_call_waits_for_a_person_and_a_clear_failure_may_be_a_result() {
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(3)))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/no")).respond_with(ResponseTemplate::new(409)).mount(&server).await;

    let fixture = Fixture::new();
    let slow = json!({"path": "/slow", "timeout_secs": 1, "error_as_result": true});
    let started = start_model(&fixture, &service_task(&fixture, &server.uri(), slow));
    run(&fixture, "worker").await;
    let current = instance(&fixture, &started.instance_id);
    assert_eq!(current.incidents[0].code, "EXTERNAL_OUTCOME_UNCERTAIN");
    assert!(current.variables.get("answer").is_none());

    for as_result in [false, true] {
        let fixture = Fixture::new();
        let settings = json!({"path": "/no", "error_as_result": as_result});
        let started = start_model(&fixture, &service_task(&fixture, &server.uri(), settings));
        run(&fixture, "worker").await;
        let current = instance(&fixture, &started.instance_id);
        if as_result {
            assert_eq!(current.variables["answer"]["status"], 409);
        } else {
            assert!(current.incidents[0].message.contains("409"));
        }
    }
}

#[test]
fn a_service_the_author_may_not_use_cannot_be_published() {
    let fixture = Fixture::new();
    let model = service_task(&fixture, "https://lab.example.com", json!({}));
    let pin = |actor| {
        crate::dispatch::processes::pin_service_snapshots(fixture.dispatcher(), actor, &model)
    };
    assert!(pin(&fixture.owner).is_ok());
    let refused = pin(&fixture.participant).unwrap_err();
    assert_eq!(refused.code, tentaflow_protocol::ProtocolErrorCode::PolicyDenied);
}
