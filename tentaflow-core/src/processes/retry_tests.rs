// ============ File: retry_tests.rs - BPMN B4.4 retry projection: kind and reason per incident, who may retry, one incident per failing activity ============

use tentaflow_protocol::processes::{ActivityVerification, ProcessIncidentRetry, ProcessInstance};

use super::repository::{self, ClaimedProcessJob};
use super::runtime::test_support::*;

fn now() -> i64 {
    super::jobs::now_ms()
}

/// A service task whose worker was interrupted before the outside call: the
/// invocation is proven unexecuted, so the incident is a plain `Job` retry.
fn failed_before_dispatch(fixture: &Fixture, label: &str) -> (ProcessInstance, ClaimedProcessJob) {
    failed_before_dispatch_of(fixture, label, &graph(label, None), None)
}

/// The same, for a flow whose answer is read through `result_expression`.
fn failed_before_dispatch_of(
    fixture: &Fixture,
    label: &str,
    flow_graph: &str,
    result_expression: Option<&str>,
) -> (ProcessInstance, ClaimedProcessJob) {
    let flow_id = flow(&fixture.db, &fixture.owner, flow_graph);
    let mut model = service_model(
        &flow_id,
        ActivityVerification::Condition {
            expression: "true".into(),
        },
    );
    for node in &mut model.nodes {
        if let tentaflow_protocol::processes::ProcessNodeKind::ServiceTask {
            result_expression: slot,
            ..
        } = &mut node.kind
        {
            *slot = result_expression.map(str::to_owned);
        }
    }
    let started = start_model(fixture, &model);
    let claim = repository::claim_job(&fixture.db, label, now())
        .unwrap()
        .unwrap();
    assert!(repository::fail_job(
        &fixture.db,
        &claim.job.job_id,
        claim.job.attempt,
        claim.job.fence,
        label,
        "INTERRUPTED",
        "controlled interruption",
        now(),
        None
    )
    .unwrap());
    (started, claim)
}

#[tokio::test]
async fn the_same_command_twice_makes_one_job() {
    let fixture = Fixture::new();
    let (started, claim) = failed_before_dispatch(&fixture, "idempotent");
    let instance =
        repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None).unwrap();
    let command = stamp("retry once");
    let first = repository::retry_job(
        &fixture.db,
        &fixture.owner,
        &command,
        &started.instance_id,
        &claim.job.job_id,
        instance.revision,
    ).map(|outcome| outcome.instance)
    .unwrap();
    let second = repository::retry_job(
        &fixture.db,
        &fixture.owner,
        &command,
        &started.instance_id,
        &claim.job.job_id,
        instance.revision,
    ).map(|outcome| outcome.instance)
    .unwrap();
    assert_eq!(
        (first.revision, first.status),
        (second.revision, second.status)
    );
    let jobs: i64 = fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM bpmn_jobs WHERE instance_id=?1",
            [&started.instance_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(jobs, 2, "the failed job and exactly one retry");
    let retried: i64 = fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM bpmn_events WHERE instance_id=?1 AND kind='job_retried'",
            [&started.instance_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retried, 1);
}

#[test]
fn the_wire_form_of_an_incident_without_a_retry_decodes_to_no_class() {
    let old = serde_json::json!({
        "incident_id":"i","node_id":null,"node_name":null,"job_id":null,"code":"X","message":"m",
        "at_ms":1,"can_retry":false,"scope_id":"s"});
    let decoded: tentaflow_protocol::processes::ProcessIncident =
        serde_json::from_value(old).unwrap();
    assert_eq!(decoded.retry, ProcessIncidentRetry::default());
    let current = serde_json::to_value(&decoded).unwrap();
    assert_eq!(current["retry"], serde_json::json!({"kind":"None"}));
    let strict =
        serde_json::from_value::<ProcessIncidentRetry>(serde_json::json!({"kind":"Job","extra":1}));
    assert!(strict.is_err(), "a view struct refuses unknown fields");
}

