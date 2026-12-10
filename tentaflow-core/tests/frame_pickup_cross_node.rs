// =============================================================================
// File: tests/frame_pickup_cross_node.rs
// Purpose: F1b P3.C-3 - verify the cross-node pickup outcome mapping (HTTP
//          status codes + log_result strings + source_node_id audit column),
//          and the B-side replay protection contract enforced by the issuer's
//          mesh_inflight_consume helper.
//
// These tests stay below the HTTP layer - they exercise the pure logic in
// `api::frame_pickup` + `services::pickup_tokens` so they run without a
// running tokio runtime / iroh manager.
//
// Run:
//   cargo test --test frame_pickup_cross_node \
//     -- --nocapture
// =============================================================================

use std::time::Duration;

use tentaflow_core::services::pickup_tokens::{PickupTokenIssuer, PickupVerifyError};

#[test]
fn mesh_inflight_consume_first_ok_second_replay() {
    let issuer = PickupTokenIssuer::new_for_tests([7u8; 32], Duration::from_secs(30));
    let wire = "fake-mesh-wire-token";
    issuer
        .mesh_inflight_consume(wire)
        .expect("first consume must succeed");
    let second = issuer.mesh_inflight_consume(wire);
    assert_eq!(second.unwrap_err(), PickupVerifyError::AlreadyConsumed);
}
