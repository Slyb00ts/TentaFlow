// ===== File: flow_engine/node_adapters/bus_transform.rs -
// BusTransformNodeAdapter (node_type "bus_transform", category "transform").
// Pure declarative reshaping - `config.expression` (CEL, required) is
// evaluated against the inbound envelope's scope (`payload`/`vars`/
// `artifacts`/`meta`) and its JSON result REPLACES the payload
// (`FlowValue::Json`); everything else on the envelope (meta, artifacts,
// variables) passes through unchanged. No LLM calls, no I/O - mirrors mockup
// M03's FHIR Observation -> cmc-wynik v2 example (PLAN §6.3).
//
// This is a DIFFERENT layer from the generic `io_mapping.rs`
// `input_mapping`/`output_mapping` (which the executor applies to every node,
// this one included, before/after `execute`): those reshape CONFIG and
// VARIABLES, never the payload itself. A flow author who only needs to stash
// a computed value in `result.variables` should use `output_mapping`, not
// this node; `bus_transform` exists for the case where the shape of the
// MESSAGE itself must change before the next `bus_publish`.
//
// `instance_id` (plan-app-platform §3.3): required config key, read exactly
// like `bus_publish`/`bus_consume`. This node does no bus I/O itself (pure
// CEL reshape, no `BusService` call), so the parsed id is validated and then
// dropped - the requirement exists for the Flow Builder UI (an instance
// select on all three `bus_*` nodes) and save-time validation (a `bus_*`
// node must name an installed instance), not for a runtime dependency. =====

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::bus::instance::BusInstanceId;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub const NODE_TYPE: &str = "bus_transform";

/// Reads and validates the required `instance_id` config key, exactly like
/// `bus_publish`'s `topic`. See this module's doc for why the value is
/// validated but not otherwise used here.
fn parse_instance_id(node: &FlowNode) -> Result<BusInstanceId> {
    let raw = node
        .config
        .get("instance_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("bus_transform requires a non-empty 'instance_id'"))?;
    Ok(BusInstanceId::parse(raw)?)
}

pub struct BusTransformNodeAdapter;

impl BusTransformNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for BusTransformNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for BusTransformNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("bus_transform node requires exactly 1 input edge"))?;
        let expr = node
            .config
            .get("expression")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow!("bus_transform requires a non-empty 'expression'"))?;
        parse_instance_id(node)?;

        let extras: [(&str, serde_json::Value); 0] = [];
        let scope = ExprScope {
            vars: &input.envelope.variables,
            payload: &input.envelope.payload,
            artifacts: &input.envelope.artifacts,
            meta: &input.envelope.meta,
            extras: &extras,
        };
        let result = evaluate(expr, &scope, None)
            .map_err(|e| anyhow!("bus_transform node '{}': {e}", node.id))?;

        let mut out = (*input.envelope).clone();
        out.payload = FlowValue::Json(result);
        Ok(out)
    }
}
