// ============ File: activity_result_tests.rs - actual pinned Flow activity results and atomic binding rejection ============


use serde_json::json;
use tentaflow_protocol::processes::{ActivityVerification, ProcessNodeKind};
use tokio_util::sync::CancellationToken;

use super::repository::self;
use super::runtime::test_support::{flow, service_model, start_model, Fixture};

fn result_graph(outcome: &str) -> String {
    let expression = format!("{{'outcome':'{outcome}','code':'REJECTED','summary':'Actual work result','outputs':{{'marker':'actual-result'}},'evidence':['log:work-1']}}");
    json!({"nodes":[{"id":"trigger","type":"trigger","config":{}},
        {"id":"result","type":"activity_result","config":{"result_expression":expression}}],
        "edges":[{"from":"trigger","to":"result","from_port":"text","to_port":"in"}]})
    .to_string()
}

fn completed_flow_fixture() -> (Fixture, tentaflow_protocol::processes::ProcessInstance) {
    let fixture = Fixture::new();
    let flow_id = flow(&fixture.db, &fixture.owner, &result_graph("Completed"));
    let mut model = service_model(
        &flow_id,
        ActivityVerification::Condition { expression: "true".into() },
    );
    let ProcessNodeKind::ServiceTask { result_expression, output_mapping, .. } =
        &mut model.nodes[1].kind
    else {
        panic!("service fixture changed kind");
    };
    *result_expression = Some("outputs.payload".into());
    output_mapping.clear();
    let started = start_model(&fixture, &model);
    (fixture, started)
}

fn open_incident_codes(fixture: &Fixture, instance_id: &str) -> Vec<String> {
    let conn = fixture.db.read().unwrap();
    let mut statement = conn
        .prepare("SELECT code FROM bpmn_incidents WHERE instance_id=?1 AND resolved_at_ms IS NULL")
        .unwrap();
    statement.query_map([instance_id], |row| row.get(0)).unwrap()
        .collect::<Result<_, _>>().unwrap()
}

/// Arms a trigger that runs `statement` the moment the flow result is durably
/// observed, so the authorization that follows sees its effect.
fn change_state_when_observed(fixture: &Fixture, statement: &str) {
    fixture.db.write().unwrap().execute_batch(&format!(
        "CREATE TRIGGER change_state_when_observed AFTER UPDATE ON bpmn_service_invocations
         WHEN NEW.phase='observed' BEGIN {statement}; END;"
    )).unwrap();
}

#[tokio::test]
async fn a_true_denial_after_the_flow_ran_still_blocks_its_result() {
    let (fixture, started) = completed_flow_fixture();
    change_state_when_observed(&fixture, "UPDATE flows SET status='draft'");
    let worker = "revoked-account-worker";
    let claim = repository::claim_job(&fixture.db, worker, chrono::Utc::now().timestamp_millis())
        .unwrap().unwrap();
    super::jobs::execute_claimed(&fixture.db, fixture.dispatcher(), worker, claim,
        CancellationToken::new()).await.unwrap();
    assert_eq!(open_incident_codes(&fixture, &started.instance_id).len(), 1);
    let revoked: bool = fixture.db.read().unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM bpmn_incidents WHERE instance_id=?1 AND message LIKE '%authority was revoked%')",
        [&started.instance_id], |row| row.get(0)).unwrap();
    assert!(revoked, "the result is blocked as observed after revocation");
}

