// ===== File: flow_engine/node_adapters/await_subagents.rs - AwaitSubagentsNodeAdapter
// (node_type "await_subagents", category logic, 1-in/1-out). Deterministic,
// graph-driven counterpart to the `core.agent_wait` tool: a node blocks until
// the named child runs settle (or the timeout elapses). The run ids come from a
// flow variable a prior `spawn` block wrote (or an explicit `run_ids` config
// list). It calls AgentRunManager::handle_agent_wait, which releases the caller's
// concurrency permit while parked (anti-livelock) and reacquires it on wake. The
// per-run results land in a flow variable; the payload also gets a short summary.
// `mode` (all|any) decides whether it waits for every run or the first finisher.
// (Harness §3.5.) =====

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::agents::{AgentPrincipal, CallerRun};
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "await_subagents";
const DEFAULT_RUN_IDS_VAR: &str = "spawned_run_ids";
const DEFAULT_OUTPUT_VARIABLE: &str = "subagent_results";
const DEFAULT_TIMEOUT_SECS: u64 = 600;
const MAX_TIMEOUT_SECS: u64 = 3600;

pub struct AwaitSubagentsNodeAdapter;

impl AwaitSubagentsNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Resolves the run ids to wait on. An explicit `run_ids` config array wins;
    /// otherwise the ids are read from the variable named by `run_ids_var`
    /// (default `spawned_run_ids`, the key `spawn` writes). Accepts a JSON array
    /// (FlowValue::Json) or a single text id. An empty set is a node error - there
    /// is nothing to wait on.
    fn resolve_run_ids(node: &FlowNode, envelope: &FlowEnvelope) -> Result<Vec<String>> {
        if let Some(arr) = node.config.get("run_ids").and_then(|v| v.as_array()) {
            let ids: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
            if !ids.is_empty() {
                return Ok(ids);
            }
        }
        let var = node
            .config
            .get("run_ids_var")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_RUN_IDS_VAR);
        let ids = match envelope.variables.get(var) {
            Some(FlowValue::Json(Value::Array(a))) => a
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect::<Vec<_>>(),
            Some(FlowValue::Text(t)) if !t.is_empty() => vec![t.clone()],
            _ => Vec::new(),
        };
        if ids.is_empty() {
            return Err(anyhow!(
                "await_subagents node '{}': no run ids in config or variable '{var}'",
                node.id
            ));
        }
        Ok(ids)
    }

    fn timeout_secs(node: &FlowNode) -> u64 {
        node.config
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(MAX_TIMEOUT_SECS)
    }

    fn mode(node: &FlowNode) -> &'static str {
        match node.config.get("mode").and_then(|v| v.as_str()) {
            Some("any") => "any",
            _ => "all",
        }
    }

    fn output_variable(node: &FlowNode) -> String {
        node.config
            .get("output_variable")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_OUTPUT_VARIABLE)
            .to_string()
    }

    /// Core wait step against an explicit manager - the path `execute` takes once
    /// it has resolved the process-global manager. Split out so a test can drive
    /// it with a manager bound to its own in-memory db.
    async fn await_with(
        &self,
        manager: &crate::agents::AgentRunManager,
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let run_ids = Self::resolve_run_ids(node, envelope)?;
        let timeout_secs = Self::timeout_secs(node);
        let mode = Self::mode(node);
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
                "await_subagents: requires a managed run context (place after agent_context)"
            ));
        }

        let args = json!({
            "run_ids": run_ids,
            "timeout_secs": timeout_secs,
            "mode": mode,
        });
        let results = manager.handle_agent_wait(&caller, &args, ctx).await?;
        Self::refuse_all_failed(&results)?;

        // A compact summary on the payload lets a downstream LLM see how the
        // delegated work settled without re-reading the full result blobs.
        let summary = Self::summarize(&results);

        let mut out: FlowEnvelope = envelope.clone();
        out.variables
            .insert(output_variable, FlowValue::Json(results));
        out.payload = FlowValue::Text(summary);
        Ok(out)
    }

    /// Stops the flow when nothing it waited for succeeded. A review loop reads
    /// a failed child as "not approved yet" and spawns it again, so a child that
    /// cannot run at all (a model missing on this node) was retried round after
    /// round, and the turn never named the cause.
    fn refuse_all_failed(results: &Value) -> Result<()> {
        let Some(map) = results.as_object().filter(|m| !m.is_empty()) else {
            return Ok(());
        };
        let failed = |entry: &Value| {
            matches!(
                entry.get("status").and_then(Value::as_str),
                Some("failed" | "interrupted")
            )
        };
        if !map.values().all(failed) {
            return Ok(());
        }
        let reasons = map
            .iter()
            .map(|(run_id, entry)| {
                let reason = entry
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason recorded");
                format!("{run_id}: {reason}")
            })
            .collect::<Vec<_>>()
            .join("; ");
        Err(anyhow!("every awaited sub-agent failed - {reasons}"))
    }

    /// One-line-per-run status summary (no result bodies) for the payload.
    fn summarize(results: &Value) -> String {
        let Some(map) = results.as_object() else {
            return "no sub-agent results".to_string();
        };
        if map.is_empty() {
            return "no sub-agent results".to_string();
        }
        map.iter()
            .map(|(run_id, entry)| {
                let status = entry
                    .get("status")
                    .and_then(|s| s.as_str())
                    .unwrap_or("unknown");
                format!("{run_id}: {status}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Default for AwaitSubagentsNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for AwaitSubagentsNodeAdapter {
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
            .ok_or_else(|| anyhow!("await_subagents: missing input edge"))?;
        let envelope = &input.envelope;

        let manager = crate::agents::agent_run_manager_global().ok_or_else(|| {
            anyhow!("await_subagents: agent run manager not available on this node")
        })?;

        self.await_with(&manager, node, envelope, ctx).await
    }
}
