// =============================================================================
// File: flow_runtime/tests/operator_tests.rs - per-operator unit tests
// =============================================================================
//
// Each test exercises one operator in isolation against a `:memory:` DB. The
// operator runs are driven via `FlowScheduler::invoke` so the full per-task
// machinery (channel construction, OperatorContext build, EOF propagation)
// is covered together with the operator body.

use std::path::Path;
use std::sync::Arc;

use crate::db::DbPool;
use crate::flow_runtime::parser::{compile, parse_flow_definition};
use crate::flow_runtime::registry;
use crate::flow_runtime::scheduler::FlowScheduler;
use crate::flow_runtime::types::CompiledFlow;

fn fresh_db() -> DbPool {
    crate::db::init(Path::new(":memory:")).expect("test db")
}

fn unique_addon(tag: &str) -> String {
    format!("addon-{tag}-{}", uuid::Uuid::new_v4())
}

fn compile_flow(json: &str) -> Arc<CompiledFlow> {
    Arc::new(compile(parse_flow_definition(json).expect("parse")).expect("compile"))
}

// -----------------------------------------------------------------------------
// Source
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Threshold
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Branch
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Aggregate
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Predict
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Sink
// -----------------------------------------------------------------------------

#[tokio::test]
async fn sink_sql_exec_requires_permission() {
    let db = fresh_db();
    let sched = Arc::new(FlowScheduler::new(db.clone()));
    let addon = unique_addon("sink-sql");
    let flow_id = format!("flow-{}", uuid::Uuid::new_v4());
    let json = format!(
        r#"{{
            "schema_version": 1,
            "id": "{flow_id}",
            "operators": [
                {{ "id": "src", "type": "Source", "params": {{ "stream": "input", "count": 1 }} }},
                {{ "id": "snk", "type": "Sink",   "params": {{ "kind": "sql_exec", "query": "INSERT INTO t VALUES (1)" }} }}
            ],
            "edges": [ {{ "from": "src", "to": "snk" }} ]
        }}"#
    );
    registry::global().register(&addon, compile_flow(&json));
    // Addon has zero declared permissions - sql.write missing → fail.
    let s = sched
        .invoke(
            &addon,
            &flow_id,
            toml::Value::Table(Default::default()),
            5_000,
            None,
            None,
        )
        .await
        .expect("invoke");
    assert_eq!(s.status, "failed");
    assert!(s.error.as_deref().unwrap_or("").contains("sql.write"));
}

#[tokio::test]
async fn sink_ui_notify_requires_events_permission() {
    // ui_notify routes through `publish_event` so the missing `events`
    // manifest permission is rejected by the same gate that protects
    // addon-issued events. Without the bus we'd short-circuit earlier;
    // bind one to reach the permission check.
    let db = fresh_db();
    let sched = Arc::new(FlowScheduler::new(db.clone()));
    sched.set_event_bus(Arc::new(crate::addon::event_bus::EventBus::new()));
    let addon = unique_addon("sink-uin");
    let flow_id = format!("flow-{}", uuid::Uuid::new_v4());
    let json = format!(
        r#"{{
            "schema_version": 1,
            "id": "{flow_id}",
            "operators": [
                {{ "id": "src", "type": "Source", "params": {{ "stream": "input", "count": 1 }} }},
                {{ "id": "snk", "type": "Sink",   "params": {{ "kind": "ui_notify", "message": "hi" }} }}
            ],
            "edges": [ {{ "from": "src", "to": "snk" }} ]
        }}"#
    );
    registry::global().register(&addon, compile_flow(&json));
    let s = sched
        .invoke(
            &addon,
            &flow_id,
            toml::Value::Table(Default::default()),
            5_000,
            None,
            None,
        )
        .await
        .expect("invoke");
    // Addon has zero declared permissions - `events` missing → publish_event
    // denies and Sink audits the error. Skip policy keeps the flow running
    // so it still completes.
    assert_eq!(s.status, "completed");
    let conn = db.read().unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'event.publish' AND result = 'denied'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        count >= 1,
        "expected at least one denied event.publish audit row"
    );
}

// -----------------------------------------------------------------------------
// Source - camera.<id> (real streaming_bus subscription)
// -----------------------------------------------------------------------------
//
// These tests use the process-wide `services::streaming_bus()` singleton.
// Camera ids are uuid-tagged per test to avoid cross-test interference; each
// test inserts its own `cameras` row owned by its addon so org/ownership
// guards exercise the real query path.

#[cfg(feature = "camera")]
fn insert_test_camera(db: &DbPool, addon_id: &str, camera_id: &str) {
    crate::db::repository::insert_camera(
        db,
        camera_id,
        addon_id,
        "test cam",
        "fake_file",
        "fake://test",
        5,
        4,
        Some(4),
        Some(2),
        "B",
        "default",
        None,
        None,
        None,
        None,
    )
    .expect("insert_camera");
}

#[cfg(feature = "camera")]
#[tokio::test]
async fn camera_source_rejects_cross_addon_owner() {
    // Camera installed by addon_a; addon_b in the same org_default tries to
    // subscribe - ownership guard refuses without leaking existence.
    let db = fresh_db();
    let sched = Arc::new(FlowScheduler::new(db.clone()));
    let addon_a = unique_addon("src-owner-a");
    let addon_b = unique_addon("src-owner-b");
    let camera_id = format!("cam-owner-{}", uuid::Uuid::new_v4());
    insert_test_camera(&db, &addon_a, &camera_id);

    let flow_id = format!("flow-{}", uuid::Uuid::new_v4());
    let json = format!(
        r#"{{
            "schema_version": 1,
            "id": "{flow_id}",
            "operators": [
                {{ "id": "src", "type": "Source", "params": {{ "stream": "camera.{camera_id}" }} }},
                {{ "id": "snk", "type": "Sink",   "params": {{}} }}
            ],
            "edges": [ {{ "from": "src", "to": "snk" }} ]
        }}"#
    );
    registry::global().register(&addon_b, compile_flow(&json));
    let status = sched
        .invoke(
            &addon_b,
            &flow_id,
            toml::Value::Table(Default::default()),
            5_000,
            None,
            None,
        )
        .await
        .expect("invoke");
    assert_eq!(status.status, "failed");
    assert!(status
        .error
        .as_deref()
        .unwrap_or("")
        .contains("camera_not_found_or_not_in_org"));
}
