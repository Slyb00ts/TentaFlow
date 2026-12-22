// ===== File: tool_task_tests.rs - Service tasks that run an addon tool =====

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use tentaflow_protocol::processes::{ActivityVerification, ProcessInstanceStatus, ProcessModel, ProcessNodeKind, ServiceImplementation};
use tokio_util::sync::CancellationToken;

use super::repository::{self, PinnedServiceSnapshot};
use super::runtime::test_support::*;
use super::tool_host::test_support::ScriptedToolHost;
use super::tool_host::ToolAccessError;

const ADDON: &str = "notes-1a2b3c4d";
const TOOL: &str = "search";

pub(super) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn tool_model(timeout_seconds: u32, result_expression: Option<&str>) -> ProcessModel {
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
        input_mapping: BTreeMap::from([("query".into(), "\"cats\"".into())]),
        output_mapping: BTreeMap::from([("answer".into(), "outputs.result.hits".into())]),
        verification: ActivityVerification::Condition {
            expression: "true".into(),
        },
        timeout_seconds,
        result_expression: result_expression.map(str::to_owned),
        implementation: ServiceImplementation::AddonTool {
            addon_id: ADDON.into(),
            tool_name: TOOL.into(),
        },
    };
    model
}

pub(super) fn fixture_with(host: &Arc<ScriptedToolHost>) -> Fixture {
    let fixture = Fixture::new();
    fixture.dispatcher().set_process_tool_host(host.clone());
    // The database side of the pin: the enabled addon row and its approved bundle.
    fixture
        .db
        .write()
        .unwrap()
        .execute(
            "INSERT INTO addons(addon_id,name,version,installed_bundle_hash) VALUES(?1,'Notes','1',?2)",
            rusqlite::params![ADDON, "b".repeat(64)],
        )
        .unwrap();
    fixture
}

pub(super) async fn run(fixture: &Fixture, worker: &str) -> repository::ClaimedProcessJob {
    let claimed = repository::claim_job(&fixture.db, worker, now_ms())
        .unwrap()
        .expect("claim the queued tool task");
    super::jobs::execute_claimed(
        &fixture.db,
        fixture.dispatcher(),
        worker,
        claimed.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    claimed
}

pub(super) fn invocation(fixture: &Fixture, job_id: &str) -> (String, String, String) {
    fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT implementation_kind,flow_id,phase FROM bpmn_service_invocations WHERE job_id=?1",
            [job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

#[tokio::test]
async fn permission_revoked_during_the_call_never_publishes_the_result() {
    let mut host = ScriptedToolHost::new(json!({"hits": 9}));
    Arc::get_mut(&mut host).unwrap().revoke_during_call = true;
    let fixture = fixture_with(&host);
    let started = start_model(&fixture, &tool_model(10, None));
    let claimed = run(&fixture, "revoked-worker").await;
    let current =
        repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None).unwrap();
    assert!(current.variables.get("answer").is_none());
    // The revocation is honoured at once: the observed result is blocked, so a
    // later recovery has nothing left to apply.
    assert_eq!(
        invocation(&fixture, &claimed.job.job_id).2,
        "observed_blocked"
    );
    assert_ne!(current.status, ProcessInstanceStatus::Completed);
    repository::recover_jobs(
        &fixture.db,
        None,
        now_ms(),
        &super::runtime::tool_authority(fixture.dispatcher()),
    )
    .unwrap();
    let after =
        repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None).unwrap();
    assert!(after.variables.get("answer").is_none());
    assert_ne!(after.status, ProcessInstanceStatus::Completed);
    assert_eq!(
        invocation(&fixture, &claimed.job.job_id).2,
        "observed_blocked"
    );
}

#[tokio::test]
async fn restart_between_dispatch_and_result_never_calls_the_tool_again() {
    let host = ScriptedToolHost::new(json!({"hits": 1}));
    let fixture = fixture_with(&host);
    let started = start_model(&fixture, &tool_model(10, None));
    let claimed = repository::claim_job(&fixture.db, "dead-worker", now_ms())
        .unwrap()
        .unwrap();
    assert!(repository::commit_job_dispatch_boundary(
        &fixture.db,
        &claimed,
        "dead-worker",
        now_ms()
    )
    .unwrap());
    assert_eq!(
        repository::recover_jobs(&fixture.db, None, now_ms(), &repository::no_tool_authority)
            .unwrap(),
        1
    );
    assert!(repository::claim_job(&fixture.db, "next-worker", now_ms())
        .unwrap()
        .is_none());
    assert!(host.calls.lock().unwrap().is_empty());
    let current =
        repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None).unwrap();
    assert!(current
        .incidents
        .iter()
        .any(|incident| incident.code == "EXTERNAL_OUTCOME_UNCERTAIN"));
}

#[test]
fn legacy_pin_snapshots_keep_their_bytes() {
    let legacy = json!({
        "info": {"node_id": "Service", "flow_id": "flow-1", "source_version": 3,
                 "graph_sha256": "a".repeat(64)},
        "graph_json": "{}"
    });
    let parsed: PinnedServiceSnapshot = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(parsed.role, repository::PinnedServiceRole::Implementation);
    assert!(parsed.implementation_kind.is_flow());
    assert_eq!(serde_json::to_value(&parsed).unwrap(), legacy);

    let mut pinned = parsed;
    pinned.implementation_kind =
        tentaflow_protocol::processes::ServiceImplementationKind::AddonTool;
    let value = serde_json::to_value(&pinned).unwrap();
    assert_eq!(value["implementation_kind"], "addon_tool");
    assert!(value.get("role").is_none());
}

#[tokio::test]
async fn publication_and_claim_deny_other_organizations_without_revealing_the_addon() {
    let host = ScriptedToolHost::new(json!(null));
    let fixture = fixture_with(&host);
    let org_b = crate::services::org::repo::create_organization(
        &fixture.db,
        "Org B",
        "org-b",
        None,
        None,
        None,
        None,
    )
    .unwrap();
    crate::services::org::repo::add_membership(
        &fixture.db,
        &org_b.org_id,
        &fixture.participant.user_id,
        "role-org-viewer",
        &fixture.participant.user_id,
    )
    .unwrap();
    let member_of_b = repository::ProcessActor {
        org_id: org_b.org_id.clone(),
        user_id: fixture.participant.user_id.clone(),
    };
    // The addon runs in the default organization (org A); an org B member names it.
    let denied = fixture
        .dispatcher()
        .snapshot_process_tool(ADDON, TOOL, &member_of_b.user_id, &member_of_b.org_id)
        .unwrap_err();
    assert_eq!(denied, ToolAccessError::OtherOrganization);
    // The publication text is the same as for an addon that does not exist.
    let mut gone = ScriptedToolHost::new(json!(null));
    {
        let gone = Arc::get_mut(&mut gone).unwrap();
        gone.org = org_b.org_id.clone();
        *gone.allow.get_mut().unwrap() = Err(ToolAccessError::Unavailable);
    }
    fixture.dispatcher().set_process_tool_host(gone);
    let missing = fixture
        .dispatcher()
        .snapshot_process_tool(ADDON, TOOL, &member_of_b.user_id, &member_of_b.org_id)
        .unwrap_err();
    assert_eq!(missing, ToolAccessError::Unavailable);
    assert_eq!(denied.to_string(), missing.to_string());
    fixture.dispatcher().set_process_tool_host(host);
    // And through the real handler function: a PolicyDenied with that text.
    let model = tool_model(10, None);
    let error = crate::dispatch::processes::pin_service_snapshots(
        fixture.dispatcher(),
        &member_of_b,
        &model,
    )
    .unwrap_err();
    assert_eq!(error.message, ToolAccessError::Unavailable.to_string());
}

/// Runs `work` and returns what was logged meanwhile.
fn captured_logs(work: impl FnOnce()) -> String {
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let sink = Sink::default();
    let writer = sink.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, work);
    let logged = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
    logged
}

#[test]
fn oversized_failure_text_is_logged_by_length_only() {
    let secret = format!("customer-secret-{}", "x".repeat(200_000));
    let logged = captured_logs(|| {
        super::jobs::failure_for_test("TOOL_ERROR", secret.clone());
    });
    assert!(logged.contains("message_len"), "{logged}");
    assert!(
        !logged.contains("customer-secret"),
        "addon text must not be logged"
    );
}

