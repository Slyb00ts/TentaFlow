// =============================================================================
// File: flow_engine/node_adapters/flow_result.rs
// Purpose: FlowResultNodeAdapter (NODE_TYPE="flow_result") — marks which
//          block's output is the answer of the whole flow. A flow with
//          parallel branches has several last blocks, and "the one that ran
//          last" depends on how long each branch happens to be; placing this
//          block after the one that holds the answer makes the choice explicit
//          and visible on the canvas. The envelope passes through unchanged.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub const NODE_TYPE: &str = "flow_result";

pub struct FlowResultNodeAdapter;

impl FlowResultNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FlowResultNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for FlowResultNodeAdapter {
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
        _node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("flow_result adapter: missing input edge"))?;
        Ok((*input.envelope).clone())
    }
}
