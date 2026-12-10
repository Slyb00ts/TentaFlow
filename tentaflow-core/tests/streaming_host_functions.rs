// =============================================================================
// File: tests/streaming_host_functions.rs - stream_subscribe/next/close (M1.W7)
// =============================================================================
//
// Drives the streaming host-function surface without standing up a wasmtime
// caller. Uses the `test_api::subscribe_for_test` helper to register a slot
// directly against the global `StreamingBus` and then exercises the lifecycle
// from the host side via the bus' broadcast API.

#![cfg(feature = "camera")]

use tentaflow_core::addon::host_functions::streaming::test_api as streaming_test;

#[test]
fn test_stream_id_validator_accepts_uuid_and_rejects_garbage() {
    let good = format!("stream_{}", uuid::Uuid::new_v4());
    assert!(streaming_test::stream_id_valid_for_test(&good));
    assert!(!streaming_test::stream_id_valid_for_test("stream_"));
    assert!(!streaming_test::stream_id_valid_for_test("not_a_stream_id"));
    // Uppercase hex must be rejected.
    let bad = "stream_AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA";
    assert!(!streaming_test::stream_id_valid_for_test(bad));
}
