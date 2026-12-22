// =============================================================================
// File: tests/service_call_rate_limit.rs - F1b P5 per-addon limiter integration
// =============================================================================
//
// Black-box validation of the per-addon rate limiter consumed by
// `addon::host_functions::service::service_request` (a.k.a. `service_call_v1`).
// End-to-end driving of the host function requires a QUIC router + service
// manager stack - instead this exercises the public limiter API plus the
// collapsed audit decision the host wrapper makes on denial.

use tentaflow_core::services::service_call_rate_limit::{
    RateLimitResult, ServiceCallRateLimitConfig, ServiceCallRateLimiter,
};

/// Two addons hitting the limiter concurrently must not steal each other's
/// budget - addon-a exhausts then addon-b still gets its full burst.
#[test]
fn addon_isolation() {
    let rl = ServiceCallRateLimiter::new(ServiceCallRateLimitConfig {
        per_addon_capacity: 5,
        per_addon_refill_per_sec: 0.01,
    });
    for _ in 0..5 {
        assert_eq!(rl.check("addon-a"), RateLimitResult::Allow);
    }
    assert!(matches!(
        rl.check("addon-a"),
        RateLimitResult::AddonLimit { .. }
    ));
    for _ in 0..5 {
        assert_eq!(
            rl.check("addon-b"),
            RateLimitResult::Allow,
            "addon-b must have a fresh bucket"
        );
    }
}
