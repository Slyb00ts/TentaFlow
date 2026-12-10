// ===== File: flow_engine/node_adapters/subagent_status.rs - SubagentStatusNodeAdapter
// (node_type "subagent_status", category logic, 1-in/1-out). Deterministic,
// graph-driven counterpart to the `core.agent_list` tool: a NON-blocking snapshot
// of the caller's child runs. It calls AgentRunManager::handle_agent_list and
// writes a `[{run_id, status}]` array to a flow variable; the payload passes
// through unchanged. Built to sit in a watch region with `interval` so a flow can
// poll "are the children done yet?" without blocking on any one of them.
// (Harness §3.4.) =====

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::agents::{AgentPrincipal, CallerRun};
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "subagent_status";
const DEFAULT_OUTPUT_VARIABLE: &str = "subagent_status";

pub struct SubagentStatusNodeAdapter;

impl SubagentStatusNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn output_variable(node: &FlowNode) -> String {
        node.config
            .get("output_variable")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_OUTPUT_VARIABLE)
            .to_string()
    }

    /// Core snapshot step against an explicit manager. Split out so a test can
    /// drive it with a manager bound to its own in-memory db.
    fn snapshot_with(
        &self,
        manager: &crate::agents::AgentRunManager,
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let output_variable = Self::output_variable(node);

        // §2.5 - the run inherits the flow context's provenance verbatim; nothing
        // here derives an actor from `user_id`.
        let principal = AgentPrincipal::new(
            ctx.user_id.clone(),
            ctx.org_id.clone(),
            ctx.origin,
            ctx.actor(),
        )
        .with_correlation_id(ctx.correlation_id.clone());
        let caller = CallerRun::from_envelope(manager.db(), ctx, envelope, principal);
        if caller.run_id.is_empty() {
            return Err(anyhow!(
                "subagent_status: requires a managed run context (place after agent_context)"
            ));
        }

        // handle_agent_list returns ACTIVE children only; the watch region's stop
        // condition therefore fires once this array is empty (all children
        // terminal). The status array reduces each entry to {run_id, status}.
        let listing = manager.handle_agent_list(&caller)?;
        let statuses: Vec<Value> = listing
            .get("runs")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .map(|r| {
                        json!({
                            "run_id": r.get("run_id").cloned().unwrap_or(Value::Null),
                            "status": r.get("status").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut out: FlowEnvelope = envelope.clone();
        out.variables
            .insert(output_variable, FlowValue::Json(Value::Array(statuses)));
        Ok(out)
    }
}

impl Default for SubagentStatusNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for SubagentStatusNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Any)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("subagent_status: missing input edge"))?;
        let envelope = &input.envelope;

        let manager = crate::agents::agent_run_manager_global().ok_or_else(|| {
            anyhow!("subagent_status: agent run manager not available on this node")
        })?;

        self.snapshot_with(&manager, node, envelope, ctx)
    }
}
