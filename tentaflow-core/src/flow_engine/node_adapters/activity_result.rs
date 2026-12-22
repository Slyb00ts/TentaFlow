// ============ File: activity_result.rs - explicit validated terminal activity results for blocking flows ============

use anyhow::{anyhow, ensure, Context, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, validate_syntax, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowDefinition, FlowNode};

pub const NODE_TYPE: &str = "activity_result";

pub fn validate_config(node: &FlowNode) -> Result<&str> {
    let expression = node
        .config
        .get("result_expression")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .context("activity_result requires a non-empty result_expression")?;
    validate_syntax(expression, None)?;
    Ok(expression)
}

pub fn validate_process_result_binding(graph_json: &str, expression: Option<&str>) -> Result<()> {
    let definition: FlowDefinition = serde_json::from_str(graph_json)?;
    if definition
        .nodes
        .iter()
        .any(|node| node.node_type == NODE_TYPE)
    {
        ensure!(
            expression.map(str::trim) == Some("outputs.payload"),
            "a service flow with activity_result requires result expression outputs.payload"
        );
    }
    Ok(())
}

/// A verification flow: its verdict is the activity result it ends with, so it
/// must have the activity result block, bound to `outputs.payload` like a service
/// flow that has one.
pub fn validate_verification_flow(graph_json: &str) -> Result<()> {
    validate_process_result_binding(graph_json, Some("outputs.payload"))?;
    let definition: FlowDefinition = serde_json::from_str(graph_json)?;
    ensure!(
        definition.nodes.iter().any(|node| node.node_type == NODE_TYPE),
        "a verification flow must end with the activity result block"
    );
    Ok(())
}

pub fn validate_graph(definition: &FlowDefinition) -> Result<()> {
    let results: Vec<_> = definition
        .nodes
        .iter()
        .filter(|node| node.node_type == NODE_TYPE)
        .collect();
    if results.is_empty() {
        return Ok(());
    }
    ensure!(
        results.len() == 1,
        "a flow must have exactly one activity_result terminal"
    );
    let terminal = results[0];
    ensure!(
        terminal.region.is_none(),
        "activity_result cannot terminate an inline loop region"
    );
    ensure!(
        definition
            .edges
            .iter()
            .all(|edge| edge.from_port != "stream"),
        "activity_result requires a blocking flow"
    );
    ensure!(
        definition.edges.iter().all(|edge| edge.from != terminal.id),
        "activity_result cannot have outgoing edges"
    );
    ensure!(
        definition
            .edges
            .iter()
            .filter(|edge| edge.to == terminal.id)
            .count()
            == 1,
        "activity_result requires exactly one input edge"
    );
    for node in &definition.nodes {
        ensure!(
            node.id == terminal.id
                || definition
                    .edges
                    .iter()
                    .any(|edge| edge.from == node.id && !edge.is_loop_back()),
            "node '{}' is a competing terminal; activity_result must be the only terminal",
            node.id
        );
    }
    validate_config(terminal)?;
    Ok(())
}

pub struct ActivityResultNodeAdapter;

impl ActivityResultNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ActivityResultNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for ActivityResultNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        Vec::new()
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        ensure!(
            inputs.len() == 1,
            "activity_result requires exactly one input edge"
        );
        let expression = validate_config(node)?;
        let input = &inputs[0].envelope;
        let scope = ExprScope {
            vars: &input.variables,
            payload: &input.payload,
            artifacts: &input.artifacts,
            meta: &input.meta,
            extras: &[],
        };
        let value = evaluate(expression, &scope, None)
            .map_err(|error| anyhow!("activity_result node '{}': {error}", node.id))?;
        let result = crate::processes::jobs::parse_contract_result(value)
            .with_context(|| format!("activity_result node '{}'", node.id))?;
        let mut envelope = (**input).clone();
        envelope.payload = FlowValue::Json(serde_json::to_value(result)?);
        Ok(envelope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use serde_json::json;
    use std::sync::Arc;

    fn node(expression: &str) -> FlowNode {
        FlowNode {
            id: "result".into(),
            node_type: NODE_TYPE.into(),
            config: json!({"result_expression": expression}),
            position: None,
            label: None,
            region: None,
        }
    }

    fn input() -> NodeInput {
        let mut envelope = FlowEnvelope::with_payload(FlowValue::Json(json!({"fixed":true})));
        envelope
            .meta
            .insert("request_id".into(), json!("server-request"));
        envelope
            .variables
            .insert("ticket".into(), FlowValue::Text("ISSUE-1".into()));
        NodeInput {
            from_node_id: "work".into(),
            from_port: "full".into(),
            envelope: Arc::new(envelope),
        }
    }

    #[tokio::test]
    async fn invalid_or_incomplete_contracts_do_not_become_success() {
        for expression in ["payload", "{'outcome':'Completed'}",
            "{'outcome':'Unknown','code':null,'summary':'x','outputs':{},'evidence':[]}",
            "{'outcome':'Error','code':'invalid code','summary':'x','outputs':{},'evidence':[]}",
            "{'outcome':'Completed','code':null,'summary':'x','outputs':{},'evidence':[],'foreign_job':'job-2'}"] {
            assert!(ActivityResultNodeAdapter::new()
                .execute(&node(expression), &[input()], &stub_ctx()).await.is_err());
        }
    }

    fn graph() -> FlowDefinition {
        serde_json::from_value(json!({"nodes":[
            {"id":"trigger", "type":"trigger", "config":{}},
            {"id":"result", "type":"activity_result", "config":{"result_expression":"payload"}}
        ],"edges":[{"from":"trigger", "to":"result"}]}))
        .unwrap()
    }

    #[test]
    fn result_graph_refuses_competing_sinks_and_duplicate_results() {
        let mut definition = graph();
        assert!(validate_graph(&definition).is_ok());
        definition.nodes.push(FlowNode {
            id: "other".into(),
            node_type: "output".into(),
            config: json!({}),
            position: None,
            label: None,
            region: None,
        });
        assert!(validate_graph(&definition)
            .unwrap_err()
            .to_string()
            .contains("competing terminal"));
        definition.nodes[2].node_type = NODE_TYPE.into();
        assert!(validate_graph(&definition)
            .unwrap_err()
            .to_string()
            .contains("exactly one"));
    }

}
