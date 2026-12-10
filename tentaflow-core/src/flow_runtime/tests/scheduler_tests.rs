// =============================================================================
// File: flow_runtime/tests/scheduler_tests.rs - DAG orchestrator unit tests
// =============================================================================
//
// Tests construct a local `FlowScheduler::new(db)` rather than touching the
// process-wide singleton. Each test owns its own `:memory:` DB so cap state,
// in-flight maps, and `flow_invocations` rows do not leak between cases.
// `CompiledFlow` instances are registered into `registry::global()` under a
// per-test prefix to keep them isolated from any other test that may run on
// the same process worker.

use std::path::Path;
use std::sync::Arc;

use crate::db::DbPool;
use crate::flow_runtime::parser::{compile, parse_flow_definition};
use crate::flow_runtime::registry;
use crate::flow_runtime::scheduler::{FlowScheduler, InvokeError, DEFAULT_CONCURRENCY_CAP};
use crate::flow_runtime::types::CompiledFlow;

fn fresh_db() -> DbPool {
    crate::db::init(Path::new(":memory:")).expect("test db")
}

fn make_flow(id: &str) -> Arc<CompiledFlow> {
    let json = format!(
        r#"{{
            "schema_version": 1,
            "id": "{id}",
            "operators": [
                {{ "id": "src", "type": "Source", "params": {{}} }},
                {{ "id": "snk", "type": "Sink",   "params": {{}} }}
            ],
            "edges": [ {{ "from": "src", "to": "snk" }} ]
        }}"#
    );
    let def = parse_flow_definition(&json).expect("parse");
    Arc::new(compile(def).expect("compile"))
}

fn unique_addon(tag: &str) -> String {
    format!("addon-{tag}-{}", uuid::Uuid::new_v4())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrency_cap_blocks_extra_invocations() {
    let db = fresh_db();
    let sched = Arc::new(FlowScheduler::new(db.clone()));
    let addon = unique_addon("cap");
    let flow_id = format!("flow-{}", uuid::Uuid::new_v4());
    registry::global().register(&addon, make_flow(&flow_id));

    // Fire many concurrent invocations. At least DEFAULT_CONCURRENCY_CAP+1
    // must be in flight at the same instant for the cap check to trip,
    // which is racy under current_thread; the multi-threaded runtime makes
    // the race tight enough that the cap reliably fires. We oversubscribe
    // by 3x so the assertion is robust against scheduling jitter.
    let attempts = (DEFAULT_CONCURRENCY_CAP * 3) as u32;
    let mut handles = Vec::new();
    for i in 0..attempts {
        let s = sched.clone();
        let a = addon.clone();
        let f = flow_id.clone();
        handles.push(tokio::spawn(async move {
            s.invoke(&a, &f, toml::Value::Integer(i as i64), 10_000, None, None)
                .await
        }));
    }

    let mut denied = 0;
    let mut ok = 0;
    for h in handles {
        match h.await.expect("join") {
            Ok(_) => ok += 1,
            Err(InvokeError::ConcurrencyCapExceeded { cap, .. }) => {
                assert_eq!(cap, DEFAULT_CONCURRENCY_CAP);
                denied += 1;
            }
            Err(other) => panic!("unexpected error: {:?}", other),
        }
    }
    assert!(denied >= 1, "expected at least one cap denial (ok={ok})");
    assert!(ok >= 1, "expected at least one successful invocation");
}
