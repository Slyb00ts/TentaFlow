// ===== File: block_names.rs — names a person can read for the blocks of a stored flow =====

use std::collections::HashMap;

use crate::db::DbPool;
use crate::flow_engine::types::FlowDefinition;

/// One block of a flow as a screen may name it: its type, and a name when the
/// flow or the block's agent gives one.
pub struct FlowBlockName {
    pub node_type: String,
    pub label: Option<String>,
}

/// Blocks of a stored flow by node id. Blocks of nested flows (an agent's own
/// loop) are absent: their ids repeat in every agent, so a caller tells them
/// apart from the flow's own blocks by their absence here.
pub fn flow_block_names(db: &DbPool, flow_id: &str) -> HashMap<String, FlowBlockName> {
    let Ok(Some(flow)) = crate::db::repository::get_flow(db, flow_id) else {
        return HashMap::new();
    };
    let Ok(graph) = serde_json::from_str::<FlowDefinition>(&flow.flow_json) else {
        return HashMap::new();
    };
    graph
        .nodes
        .into_iter()
        .map(|node| {
            let agent_name = || {
                let id = node.config.get("agent_id")?.as_str()?;
                let agent = crate::db::repository::get_agent(db, id).ok()??;
                Some(agent.display_name.filter(|n| !n.is_empty()).unwrap_or(agent.name))
            };
            let label = node.label.clone().filter(|l| !l.is_empty()).or_else(agent_name);
            (
                node.id,
                FlowBlockName {
                    node_type: node.node_type,
                    label,
                },
            )
        })
        .collect()
}
