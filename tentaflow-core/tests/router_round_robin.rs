// =============================================================================
// File: tests/router_round_robin.rs
// F2 P2.a - integration tests for the round-robin pool strategy. The
// rotation kernel lives in `services::runtime::strategy::rank`; this file
// verifies behaviour at the surface the executor sees (Strategy enum,
// StrategyState shared across requests, fairness under concurrency) and
// pins migration v33 (`model_aliases.strategy` CHECK constraint accepts
// `round_robin`).
// =============================================================================

use tentaflow_core::services::catalog::Strategy;
use tentaflow_core::services::handles_cache::BackendHandle;
use tentaflow_core::services::runtime::strategy::{rank, StrategyState};
use tentaflow_core::services::runtime::target::ResolvedExecutionTarget;

fn target(name: &str) -> ResolvedExecutionTarget {
    ResolvedExecutionTarget::Local {
        service_id: 1,
        model_name: name.to_string(),
        handle: BackendHandle::Embedded {
            model_name: name.to_string(),
            node_id: "n".into(),
            engine_id: "test-engine".into(),
        },
    }
}

#[test]
fn round_robin_skips_unhealthy_target() {
    // The executor enforces health by trimming the candidate list before
    // calling rank. Simulate that here: a healthy filter drops candidate
    // "b" entirely so rotation runs over [a, c] only.
    let all = vec![target("a"), target("b"), target("c")];
    let down: &str = "b";
    let healthy: Vec<ResolvedExecutionTarget> = all
        .iter()
        .filter(|t| t.requested_model() != down)
        .cloned()
        .collect();
    assert_eq!(healthy.len(), 2);
    let state = StrategyState::new();
    let mut counts = [0u32; 2];
    for _ in 0..20 {
        let ranked = rank(&healthy, Strategy::RoundRobin, &state);
        match ranked[0].requested_model() {
            "a" => counts[0] += 1,
            "c" => counts[1] += 1,
            other => panic!("unhealthy target leaked: {other}"),
        }
    }
    assert_eq!(counts, [10, 10]);
}

// -----------------------------------------------------------------------------
// Migration v33 - model_aliases.strategy CHECK accepts round_robin
// -----------------------------------------------------------------------------
