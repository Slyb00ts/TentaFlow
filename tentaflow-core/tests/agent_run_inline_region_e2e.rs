// =============================================================================
// File: tests/agent_run_inline_region_e2e.rs - single-graph "Agent Run" harness
// (inline loop region).
//
// The seeded `agent_run_flow_json()` graph compiles with the production adapter
// set and passes R1-R11, with the `agent_turn` region resolved to
// entry=compact_context / exit=tool_exec and the parsed budget/final_pass.
// =============================================================================

use std::sync::Arc;

use tentaflow_core::agents::AgentServiceSlot;
use tentaflow_core::db::seed::agent_run_flow_json;
use tentaflow_core::flow_engine::cache::CompiledFlow;
use tentaflow_core::flow_engine::node_adapter::AdapterRegistry;
use tentaflow_core::flow_engine::node_adapters::{
    CompactContextNodeAdapter, ConversationHistoryNodeAdapter, LlmNodeAdapter, OutputNodeAdapter,
    PersistTurnNodeAdapter, ToolExecNodeAdapter, TriggerNodeAdapter,
};
use tentaflow_core::flow_engine::validation::validate;

// -----------------------------------------------------------------------------
// Layer 1 - the seeded single graph compiles and validates.
// -----------------------------------------------------------------------------

/// Production adapter set needed to validate + compile the full "Agent Run"
/// graph (agent_context/tool_exec/agent_router need a service slot, which can be
/// empty: validation/compile never call into the slot - only `execute` does).
fn full_registry(slot: AgentServiceSlot) -> AdapterRegistry {
    let mut r = AdapterRegistry::new();
    r.register(Arc::new(TriggerNodeAdapter::new()));
    r.register(Arc::new(OutputNodeAdapter::new()));
    r.register(Arc::new(ConversationHistoryNodeAdapter::new()));
    r.register(Arc::new(PersistTurnNodeAdapter::new()));
    r.register(Arc::new(CompactContextNodeAdapter::new()));
    r.register(Arc::new(
        tentaflow_core::flow_engine::node_adapters::AgentContextNodeAdapter::new(slot.clone()),
    ));
    r.register(Arc::new(ToolExecNodeAdapter::new(slot.clone())));
    r.register(Arc::new(
        tentaflow_core::flow_engine::node_adapters::AgentRouterNodeAdapter::new(slot),
    ));
    r.register_llm(Arc::new(LlmNodeAdapter::new()));
    r
}

fn empty_slot() -> AgentServiceSlot {
    Arc::new(parking_lot::RwLock::new(None))
}

#[test]
fn seeded_agent_run_graph_validates_and_compiles_with_region() {
    let reg = full_registry(empty_slot());
    let json = agent_run_flow_json();

    // R1–R11 must pass on the exact seeded graph.
    let def = serde_json::from_str(&json).expect("agent_run_flow_json parses");
    validate(&def, &reg).expect("seeded Agent Run must pass R1–R11");

    // Compile resolves the single inline loop region.
    let compiled = CompiledFlow::from_json("00000000-0000-4000-8000-000000000012", &json, &reg)
        .expect("seeded Agent Run must compile");

    assert_eq!(compiled.regions.len(), 1, "exactly one inline loop region");
    let region = &compiled.regions[0];
    assert_eq!(region.id, "agent_turn");

    // Entry is compact_context (region config holder), exit is tool_exec
    // (loop_back source + edge to persist_turn).
    let entry_def = compiled.execution_order[region.entry_pos];
    let exit_def = compiled.execution_order[region.exit_pos];
    assert_eq!(
        compiled.definition.nodes[entry_def].node_type,
        "compact_context"
    );
    assert_eq!(compiled.definition.nodes[exit_def].node_type, "tool_exec");

    // The region body is exactly the three marked nodes.
    assert_eq!(region.member_pos.len(), 3);

    // Budget + final_pass parsed from the entry node config.
    assert_eq!(region.max_iterations, 25);
    assert!(region.final_pass);
}
