// =============================================================================
// File: tests/rate_limit_tests.rs - token-bucket rate limiter integration tests
// =============================================================================
//
// Exercises `api::rate_limit::RateLimiter` directly: burst budget, per-IP
// isolation, refill recovery, global ceiling, retry-after surfacing.

use tentaflow_core::api::rate_limit::{RateLimitConfig, RateLimitResult, RateLimiter};

fn cfg_small() -> RateLimitConfig {
    RateLimitConfig {
        per_ip_capacity: 5,
        per_ip_refill_per_sec: 1.0,
        global_capacity: 1_000,
        global_refill_per_sec: 1_000.0,
    }
}

#[test]
fn burst_allowed_then_ip_limit_with_retry_after() {
    let rl = RateLimiter::new(cfg_small());
    let ip = "10.0.0.1";
    for _ in 0..5 {
        assert_eq!(rl.check(ip), RateLimitResult::Allow);
    }
    match rl.check(ip) {
        RateLimitResult::IpLimit {
            ip: got,
            retry_after_secs,
        } => {
            assert_eq!(got, ip);
            assert!(retry_after_secs > 0.0);
            assert!(retry_after_secs <= 1.0);
        }
        other => panic!("expected IpLimit, got {:?}", other),
    }
}
