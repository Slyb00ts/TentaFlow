// ===== File: flow_engine/node_adapters/subflow.rs - SubflowNodeAdapter
// (node_type "subflow", category logic). General-purpose flow composition: runs
// another flow as the body of this one via the shared SubflowRunner. The current
// envelope is the child's trigger input; the child's final envelope is returned
// as this block's output, with the child artifacts re-exported under the
// `subflow.{node_id}.` prefix (artifacts are add-only - the prefix avoids
// colliding with the parent's keys). Recursion is bounded by a depth cap and a
// visited-flow cycle guard that live in ExecutionContext, not envelope.meta, so
// a WASM addon node that rewrites the whole envelope cannot zero them out.
// (Harness §3.5 block 8, §3.5.0, §3.10.) =====

use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use futures::stream::BoxStream;

use crate::flow_engine::envelope::{ArtifactProvenance, EnvelopeDelta, FlowEnvelope, NodeInput};
use crate::flow_engine::node_adapter::{
    ExecutionContext, NodeAdapter, PortSpec, StreamProducerAdapter,
};
use crate::flow_engine::subflow_runner::{SubflowRunnerSlot, MAX_SUBFLOW_DEPTH};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "subflow";

pub struct SubflowNodeAdapter {
    runner: SubflowRunnerSlot,
}

impl SubflowNodeAdapter {
    pub fn new(runner: SubflowRunnerSlot) -> Self {
        Self { runner }
    }

    /// Reads the target flow id from node config. Required - a subflow block
    /// with no `flow_id` is a misconfiguration, so this is a node error rather
    /// than a silent passthrough.
    fn flow_id(node: &FlowNode) -> Result<String> {
        node.config
            .get("flow_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("subflow: missing config 'flow_id'"))
    }

    /// Clamps the configured `timeout_ms` against the parent deadline: a subflow
    /// can shorten its run but never extend the flow's overall deadline (same
    /// contract as the addon block). Absent config leaves the parent deadline
    /// untouched.
    fn clamp_deadline(node: &FlowNode, parent: Option<Instant>) -> Option<Instant> {
        let configured = node
            .config
            .get("timeout_ms")
            .and_then(|v| v.as_u64())
            .filter(|n| *n > 0)
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        match (parent, configured) {
            (Some(p), Some(c)) => Some(p.min(c)),
            (Some(p), None) => Some(p),
            (None, c) => c,
        }
    }

    /// Resolves the runner, runs the recursion guards, and builds the child
    /// trigger envelope + clamped child context - the setup shared by `execute`
    /// (blocking) and `produce_stream` (streaming forward). Returns the resolved
    /// flow id, the child input envelope, the runner handle, and the child ctx.
    fn prepare<'a>(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &'a ExecutionContext,
    ) -> Result<(
        String,
        FlowEnvelope,
        std::sync::Arc<crate::flow_engine::subflow_runner::SubflowRunner>,
        ExecutionContext,
    )> {
        let flow_id = Self::flow_id(node)?;

        // Depth guard (§3.10): the child would run at depth+1, so a parent
        // already at the cap cannot descend further.
        if ctx.subflow_depth >= MAX_SUBFLOW_DEPTH {
            return Err(anyhow!(
                "subflow: max nesting depth {MAX_SUBFLOW_DEPTH} reached (flow '{flow_id}')"
            ));
        }
        // Cycle guard (§3.10): the flow id is on the visited stack path - this
        // also covers a block referencing its own enclosing flow (self-ref),
        // since the enclosing flow id was pushed by the level above.
        if ctx.subflow_visited.iter().any(|v| v == &flow_id) {
            return Err(anyhow!(
                "subflow: cycle detected - flow '{flow_id}' already on the call path"
            ));
        }

        let runner = self
            .runner
            .read()
            .clone()
            .ok_or_else(|| anyhow!("subflow: SubflowRunner slot not wired"))?;

        let input_envelope: FlowEnvelope = inputs
            .first()
            .map(|i| (*i.envelope).clone())
            .unwrap_or_else(|| (*ctx.initial_envelope).clone());

        let mut child_ctx = ctx.clone();
        child_ctx.deadline = Self::clamp_deadline(node, ctx.deadline);

        Ok((flow_id, input_envelope, runner, child_ctx))
    }
}

#[async_trait]
impl NodeAdapter for SubflowNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        // `stream` (§3.11 B) forwards the child flow's stream producer output;
        // `full` is the blocking child result. A flow wiring `stream` makes this
        // block the parent's stream producer (R7); `full` keeps the blocking
        // composition path.
        vec![
            PortSpec::new("stream", FlowDataType::Any),
            PortSpec::new("full", FlowDataType::Any),
        ]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        // The current envelope is the child's trigger input. The runner clones
        // the child ctx and rewrites the execution_id / usage_sink / depth /
        // visited; guards + clamped deadline are applied in `prepare`.
        let (flow_id, input_envelope, runner, child_ctx) = self.prepare(node, inputs, ctx)?;

        let child_final = runner
            .run(&flow_id, input_envelope.clone(), &child_ctx, 1, false)
            .await?;

        // Output = parent input envelope as the base (preserves the parent's
        // artifacts + provenance) with the child's payload / context / variables
        // / meta overlaid, and the child's artifacts re-exported under the
        // `subflow.{node_id}.` prefix so they never collide with parent keys
        // (artifacts are add-only).
        let mut out = input_envelope;
        out.payload = child_final.payload;
        out.context = child_final.context;
        out.variables = child_final.variables;
        out.meta = child_final.meta;
        out.releases = child_final.releases;

        let now_ms = ctx.clock.now_ms();
        for (key, value) in child_final.artifacts {
            let prefixed = format!("subflow.{}.{}", node.id, key);
            // put_artifact rejects duplicates; the prefix makes a collision
            // impossible in practice, but propagate the error rather than panic
            // if a parent already produced the same prefixed key.
            out.put_artifact(
                prefixed,
                value,
                ArtifactProvenance {
                    producer_node_id: node.id.clone(),
                    producer_node_type: NODE_TYPE.to_string(),
                    timestamp_ms: now_ms,
                },
            )
            .map_err(|e| anyhow!("subflow '{}': re-export artifact: {e}", node.id))?;
        }

        Ok(out)
    }
}

/// §3.11 B - when a flow wires this block's `stream` output port, the subflow is
/// the parent's stream producer: it forwards the child flow's own stream
/// producer output token-by-token. The child runs in streaming mode via
/// `SubflowRunner::run_streaming`; a child without a streaming end-shape falls
/// back to one terminal delta (the runner wraps the blocking result), so a
/// `stream`-wired subflow always streams. The executor's producer finalizer
/// aggregates the forwarded deltas into the parent outcome, so the child's own
/// outcome receiver is dropped here.
#[async_trait]
impl StreamProducerAdapter for SubflowNodeAdapter {
    async fn produce_stream(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        let (flow_id, input_envelope, runner, child_ctx) = self.prepare(node, inputs, ctx)?;
        let exec = runner
            .run_streaming(&flow_id, input_envelope, &child_ctx, 1, false)
            .await?;
        Ok(exec.stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrations, DbPool};
    use crate::flow_engine::dispatcher::build_registry_for_test;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::node_adapter::AdapterRegistry;
    use crate::flow_engine::subflow_runner::SubflowRunner;
    use serde_json::json;
    use std::sync::Arc;

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("memory db");
        migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    /// Inserts a flow with a fixed id (create_flow mints random UUIDs; tests
    /// need a known id to reference as a subflow body).
    fn insert_flow(pool: &DbPool, id: &str, name: &str, flow_json: &str, status: &str) {
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO flows (id, name, service_type, flow_json, status, is_default) \
             VALUES (?1, ?2, NULL, ?3, ?4, 0)",
            rusqlite::params![id, name, flow_json, status],
        )
        .expect("insert flow");
    }

    /// trigger → output passthrough body: the trigger emits the initial
    /// envelope, output echoes it. The Text payload travels trigger.text →
    /// output.text (the typed port names the adapters expose). We assert the
    /// payload survives the round-trip.
    fn passthrough_flow_json() -> String {
        json!({
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "o", "type": "output", "config": {"format": "text"}}
            ],
            "edges": [
                {"from": "t", "from_port": "text", "to": "o", "to_port": "text"}
            ]
        })
        .to_string()
    }

    fn registry_and_runner(pool: DbPool) -> (Arc<AdapterRegistry>, SubflowRunnerSlot) {
        let registry = Arc::new(build_registry_for_test());
        let slot: SubflowRunnerSlot = Arc::new(parking_lot::RwLock::new(None));
        let runner = Arc::new(SubflowRunner::new(pool, Arc::downgrade(&registry)));
        *slot.write() = Some(runner);
        (registry, slot)
    }

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "sf1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(env: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "trigger".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    #[tokio::test]
    async fn cycle_guard_fires_on_self_reference() {
        let pool = db();
        insert_flow(
            &pool,
            "dddddddd-0000-0000-0000-000000000001",
            "child",
            &passthrough_flow_json(),
            "active",
        );
        let (_registry, slot) = registry_and_runner(pool.clone());

        let mut ctx = stub_ctx();
        // The flow id is already on the visited path (as if an outer level
        // already entered it) → self/loop reference must be rejected.
        ctx.subflow_visited = Arc::new(vec!["dddddddd-0000-0000-0000-000000000001".into()]);

        let err = SubflowNodeAdapter::new(slot)
            .execute(
                &node(json!({"flow_id": "dddddddd-0000-0000-0000-000000000001"})),
                &[input(FlowEnvelope::empty())],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cycle detected"), "{err}");
    }

    /// The run-time guard, reached through the real `subflow` adapter: a bus
    /// flow's service account may not run a body that publishes, but the same
    /// body runs for any other caller.
    #[tokio::test]
    async fn a_service_account_run_may_not_enter_a_publishing_body() {
        use crate::auth::actor::ActorKind;
        let pool = db();
        let child_id = "ffff0000-subf-guard-0000-000000000001";
        let publishing = json!({
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "p", "type": "bus_publish", "config": {
                    "instance_id": "tentabus-aaaaaaaa", "topic": "orders.done"
                }}
            ],
            "edges": []
        })
        .to_string();
        insert_flow(&pool, child_id, "publishing-body", &publishing, "active");
        let (_registry, slot) = registry_and_runner(pool.clone());

        let mut ctx = stub_ctx();
        ctx.origin = crate::flow_engine::dispatcher::FlowOrigin::Bus;
        ctx.actor_kind = ActorKind::ApiKey;
        ctx.actor_id = Some("key-1".into());
        ctx.actor_user_id = None;
        let err = SubflowNodeAdapter::new(slot)
            .execute(
                &node(json!({"flow_id": child_id})),
                &[input(FlowEnvelope::empty())],
                &ctx,
            )
            .await
            .expect_err("a service account must not run a publishing body");
        assert!(err.to_string().contains("service account"), "got: {err}");
    }
}
