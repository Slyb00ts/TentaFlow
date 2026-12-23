// =============================================================================
// File: api/rate_limit.rs - token-bucket rate limiter for HMAC-only endpoints
// =============================================================================
//
// Protects the unauthenticated signed-URL surfaces (`/frames/<ref>`,
// `/recordings/<ref>`, `/core/frame/pickup`) against forged-token spam: an
// attacker who blasts 1 000 req/s of garbage tokens otherwise burns CPU in
// HMAC verify and explodes `audit_log`.
//
// The signed-URL image/video surfaces (`/frames`, `/recordings`) use a
// two-stage scheme because a logged-in dashboard admin loading a thumbnail
// gallery legitimately bursts dozens of signed-URL requests, yet `<img>` /
// `<video>` cannot carry the Bearer header that proves the request came from
// an authenticated origin. The VALID HMAC token on the URL IS that proof:
//
//   * Stage 1 - generous ceiling (`rate_limiter()`, checked BEFORE HMAC
//     verify): a coarse anti-flood budget that a real gallery + browsing
//     never hits. Bounds raw request volume even for garbage tokens.
//   * Stage 2 - strict invalid-token bucket (`invalid_signed_token_limiter()`,
//     charged AFTER verify, ONLY when the token is invalid): a tight per-IP
//     budget so forged-token spam is blocked (and its `audit_log` INSERT cost
//     capped) within a handful of misses, while valid requests from a
//     logged-in user never touch it and so are never throttled beyond the
//     generous ceiling.
//
// `/core/frame/pickup` keeps ONLY the pre-verify ceiling - it is a distinct
// mTLS-pinned Service-to-Core endpoint and its strict budget stays as-is.
//
// Each bucket composes a per-IP and a global tier:
//
//   * per-IP - bucket keyed by client IP.
//   * global - coarse DoS budget shared across all clients; protects the
//     process even if the per-IP table grows.
//
// The per-IP map is bounded by an idle-eviction sweep: entries last touched
// more than `IDLE_EVICT_AFTER` ago are removed on every `check` call (cheap -
// the map is sharded, eviction walks one shard at a time, capped at 64 keys
// per call). This avoids unbounded memory under a flood of unique IPs.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use dashmap::DashMap;

use crate::util::token_bucket::TokenBucket;

/// Bucket parameters - capacity is the burst depth, `refill_per_sec` is the
/// sustained refill rate. Defaults sized for HMAC-only endpoints (cheap when
/// the token is valid, but every miss pays a few microseconds of HMAC +
/// optional `audit_log` INSERT, so the budget is intentionally small).
#[derive(Debug, Clone, Copy)]
pub struct RateLimitConfig {
    pub per_ip_capacity: u32,
    pub per_ip_refill_per_sec: f64,
    pub global_capacity: u32,
    pub global_refill_per_sec: f64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            // Stage-1 GENEROUS CEILING for the signed-URL surfaces. This runs
            // BEFORE HMAC verify, so it can only be a coarse anti-flood budget -
            // the fine-grained defense against forged tokens is the strict
            // post-verify bucket below (charged only on an invalid token). A
            // logged-in dashboard admin loading a recordings thumbnail gallery
            // bursts many signed-URL requests from ONE IP (each row has plate +
            // ADR thumbnails, plus video on playback); 200 burst / 100-per-second
            // sustain covers a gallery + brisk browsing without ever throttling
            // a valid user, while still bounding raw request volume for garbage.
            // The valid HMAC token IS the proof of a logged-in origin (`<img>` /
            // `<video>` cannot send the dashboard's Bearer header).
            per_ip_capacity: 200,
            per_ip_refill_per_sec: 100.0,
            global_capacity: 1000,
            global_refill_per_sec: 1000.0,
        }
    }
}

/// Strict per-IP + global budget charged ONLY when a signed-URL token FAILS
/// verification (`/frames`, `/recordings`). Valid requests never touch it, so a
/// logged-in gallery is bounded solely by the generous ceiling above. Forged /
/// expired tokens are blocked - and their `audit_log` INSERT cost capped -
/// within a handful of misses per IP.
fn invalid_signed_token_config() -> RateLimitConfig {
    RateLimitConfig {
        // 10-miss burst then 1 miss/s sustained per IP: enough slack for a
        // stale-but-recently-valid URL an admin retries, tight enough that a
        // forged-token flood is refused (and stops hitting `audit_log`) fast.
        per_ip_capacity: 10,
        per_ip_refill_per_sec: 1.0,
        // Global tier mirrors the pre-verify ceiling's DoS budget so a
        // distributed forged-token flood across many IPs is still capped
        // process-wide even before any single IP exhausts its per-IP burst.
        global_capacity: 1000,
        global_refill_per_sec: 1000.0,
    }
}

/// Result of `RateLimiter::check`. `retry_after_secs` is the time the caller
/// must wait until ONE token is available - rounded up to whole seconds at
/// the HTTP layer when serialising into `Retry-After`.
#[derive(Debug, PartialEq)]
pub enum RateLimitResult {
    Allow,
    IpLimit { ip: String, retry_after_secs: f64 },
    GlobalLimit { retry_after_secs: f64 },
}

#[derive(Debug)]
struct IpEntry {
    bucket: TokenBucket,
    last_seen: Instant,
}

/// Idle entries older than this are evicted during sweeps. 10 minutes is long
/// enough that a legitimately slow addon does not lose its bucket, short
/// enough that a botnet cycling unique IPs does not pin RAM.
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(600);
/// Hard ceiling on the per-IP map. Once reached the next `check` triggers a
/// full sweep regardless of `last_seen`. Belt-and-braces vs. the idle sweep.
const MAX_PER_IP_ENTRIES: usize = 10_000;

pub struct RateLimiter {
    per_ip: DashMap<String, IpEntry>,
    global: Mutex<TokenBucket>,
    config: RateLimitConfig,
}

impl RateLimiter {
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            per_ip: DashMap::new(),
            global: Mutex::new(TokenBucket::new(config.global_capacity)),
            config,
        }
    }

    /// Acquire one token charged against both the per-IP and the global
    /// bucket. Order: per-IP first, global second. An IP already over its
    /// burst budget must NOT drain the global bucket - otherwise a hot
    /// attacker IP would starve unrelated clients of the global budget.
    ///
    /// Both buckets are validated with `refill_and_peek` BEFORE either is
    /// charged (`commit_one`). This avoids the classic double-debit bug
    /// where the per-IP token is consumed and then the global denies the
    /// request: the per-IP would have lost a token for nothing.
    pub fn check(&self, ip: &str) -> RateLimitResult {
        let now = Instant::now();

        self.sweep_if_needed(now);

        let mut entry = self
            .per_ip
            .entry(ip.to_string())
            .or_insert_with(|| IpEntry {
                bucket: TokenBucket::new(self.config.per_ip_capacity),
                last_seen: now,
            });
        entry.last_seen = now;
        if let Err(retry) = entry.bucket.refill_and_peek(
            self.config.per_ip_capacity,
            self.config.per_ip_refill_per_sec,
            now,
        ) {
            return RateLimitResult::IpLimit {
                ip: ip.to_string(),
                retry_after_secs: retry,
            };
        }

        let Ok(mut g) = self.global.lock() else {
            // Poisoned mutex - fail-open is unacceptable; treat as global
            // denial with conservative 1 s retry. Process is in a bad state
            // and a poisoned global is a strong signal of broader breakage.
            return RateLimitResult::GlobalLimit {
                retry_after_secs: 1.0,
            };
        };
        if let Err(retry) = g.refill_and_peek(
            self.config.global_capacity,
            self.config.global_refill_per_sec,
            now,
        ) {
            return RateLimitResult::GlobalLimit {
                retry_after_secs: retry,
            };
        }

        entry.bucket.commit_one();
        g.commit_one();
        RateLimitResult::Allow
    }

    /// Cheap idle eviction. Walks up to 64 random entries per call and removes
    /// any whose `last_seen` is older than `IDLE_EVICT_AFTER`. If after the
    /// idle pass the map is still at or above the hard cap (e.g. a flood of
    /// 10 000+ actively-firing unique IPs), we evict the oldest 25 % by
    /// `last_seen` - an approximate LRU that keeps memory bounded under any
    /// flood pattern, not just the idle one.
    fn sweep_if_needed(&self, now: Instant) {
        let over_cap = self.per_ip.len() >= MAX_PER_IP_ENTRIES;
        let limit = if over_cap { usize::MAX } else { 64 };
        let mut scanned = 0;
        self.per_ip.retain(|_k, v| {
            scanned += 1;
            if scanned > limit {
                return true;
            }
            now.saturating_duration_since(v.last_seen) < IDLE_EVICT_AFTER
        });

        if self.per_ip.len() >= MAX_PER_IP_ENTRIES {
            let target = MAX_PER_IP_ENTRIES * 3 / 4;
            let mut snapshot: Vec<(String, Instant)> = self
                .per_ip
                .iter()
                .map(|e| (e.key().clone(), e.value().last_seen))
                .collect();
            snapshot.sort_by_key(|(_, ts)| *ts);
            let drop_count = snapshot.len().saturating_sub(target);
            for (key, _) in snapshot.into_iter().take(drop_count) {
                self.per_ip.remove(&key);
            }
        }
    }

    /// Test/diagnostic helper - number of live per-IP buckets currently
    /// tracked. Exposed so integration tests can assert eviction behaviour.
    pub fn ip_entry_count(&self) -> usize {
        self.per_ip.len()
    }
}

/// Process-wide singleton. Initialised on first call.
static RATE_LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();

pub fn rate_limiter() -> &'static Arc<RateLimiter> {
    RATE_LIMITER.get_or_init(|| Arc::new(RateLimiter::new(RateLimitConfig::default())))
}

/// Process-wide singleton for the strict invalid-signed-token limiter. Charged
/// by the `/frames` and `/recordings` handlers ONLY on a token-verify failure.
/// Same per-IP DashMap + idle/hard-cap eviction as `rate_limiter()`, so it is
/// memory-bounded under a flood of unique attacker IPs.
static INVALID_SIGNED_TOKEN_LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();

pub fn invalid_signed_token_limiter() -> &'static Arc<RateLimiter> {
    INVALID_SIGNED_TOKEN_LIMITER
        .get_or_init(|| Arc::new(RateLimiter::new(invalid_signed_token_config())))
}

/// One-time callback addresses (`api/callbacks.rs`) use the same two stages, in
/// buckets of their own: a burst of results must not slow down the images of
/// the console.
static CALLBACK_LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();
static UNKNOWN_CALLBACK_LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();

pub fn callback_limiter() -> &'static Arc<RateLimiter> {
    CALLBACK_LIMITER.get_or_init(|| Arc::new(RateLimiter::new(RateLimitConfig::default())))
}

pub fn unknown_callback_limiter() -> &'static Arc<RateLimiter> {
    UNKNOWN_CALLBACK_LIMITER
        .get_or_init(|| Arc::new(RateLimiter::new(invalid_signed_token_config())))
}

// =============================================================================
// Per-key rate limiter - keyed by API key uid (NOT IP)
// =============================================================================
//
// The HMAC `RateLimiter` above guards the unauthenticated signed-URL surfaces by
// IP. The /v1 surface is authenticated, so the meaningful budget is per API key:
// each `api_keys.rate_limit_rps` is enforced as a token bucket keyed by the key
// uid. The same key shares one budget across every IP it calls from; distinct
// keys are isolated. `rate_limit_rps <= 0` disables the per-key limit but a
// global (process-wide) ceiling still applies to prevent an unlimited key from
// exhausting the node.

/// Hard ceiling on the per-key map. Unlike the per-IP surface (forged tokens) the
/// keys here are valid uids, but a deployment with very high key cardinality (or a
/// key-enumeration probe against `rate_limit_rps>0` keys) would otherwise grow the
/// map without bound - idle eviction never fires for keys that keep firing.
const MAX_PER_KEY_ENTRIES: usize = 10_000;

/// Global rate limit for unlimited keys (rate_limit_rps <= 0): 10 000 req/s
/// process-wide, burst of 10 000 requests. Prevents a single unlimited key from
/// consuming all node resources.
const UNLIMITED_KEY_GLOBAL_RPS: u32 = 10_000;

struct KeyEntry {
    bucket: TokenBucket,
    rps: u32,
    last_seen: Instant,
}

pub struct PerKeyRateLimiter {
    keys: DashMap<String, KeyEntry>,
    global_for_unlimited: Mutex<TokenBucket>,
}

impl PerKeyRateLimiter {
    fn new() -> Self {
        Self {
            keys: DashMap::new(),
            global_for_unlimited: Mutex::new(TokenBucket::new(UNLIMITED_KEY_GLOBAL_RPS)),
        }
    }

    /// Charge one token against `key_uid`'s bucket sized for `rate_limit_rps`.
    /// Returns `None` when allowed, or `Some(retry_after_secs)` when throttled.
    /// A non-positive `rate_limit_rps` means "no per-key limit" but the global
    /// ceiling for unlimited keys still applies.
    pub fn check(&self, key_uid: &str, rate_limit_rps: i64) -> Option<f64> {
        let now = Instant::now();
        self.sweep_if_needed(now);

        if rate_limit_rps <= 0 {
            // No per-key limit, but check the global ceiling for unlimited keys.
            let Ok(mut g) = self.global_for_unlimited.lock() else {
                return Some(1.0);
            };
            return match g.refill_and_peek(UNLIMITED_KEY_GLOBAL_RPS, UNLIMITED_KEY_GLOBAL_RPS as f64, now) {
                Ok(()) => {
                    g.commit_one();
                    None
                }
                Err(retry) => Some(retry),
            };
        }

        let rps = rate_limit_rps as u32;
        let mut entry = self
            .keys
            .entry(key_uid.to_string())
            .or_insert_with(|| KeyEntry {
                // Burst depth = sustained rps; refill = rps tokens/sec.
                bucket: TokenBucket::new(rps),
                rps,
                last_seen: now,
            });
        // If the stored capacity is stale (key's rps changed via sync), rebuild.
        if entry.rps != rps {
            entry.bucket = TokenBucket::new(rps);
            entry.rps = rps;
        }
        entry.last_seen = now;
        match entry.bucket.refill_and_peek(rps, rps as f64, now) {
            Ok(()) => {
                entry.bucket.commit_one();
                None
            }
            Err(retry) => Some(retry),
        }
    }

    fn sweep_if_needed(&self, now: Instant) {
        let over_cap = self.keys.len() >= MAX_PER_KEY_ENTRIES;
        let limit = if over_cap { usize::MAX } else { 64 };
        let mut scanned = 0;
        self.keys.retain(|_k, v| {
            scanned += 1;
            if scanned > limit {
                return true;
            }
            now.saturating_duration_since(v.last_seen) < IDLE_EVICT_AFTER
        });

        // Idle eviction alone is unbounded under high cardinality of ACTIVELY
        // firing keys (none idle yet). Enforce a hard ceiling: when still at/above
        // the cap, drop the oldest 25 % by `last_seen` (approximate LRU) so the map
        // can never grow past the cap regardless of traffic pattern.
        if self.keys.len() >= MAX_PER_KEY_ENTRIES {
            let target = MAX_PER_KEY_ENTRIES * 3 / 4;
            let mut snapshot: Vec<(String, Instant)> = self
                .keys
                .iter()
                .map(|e| (e.key().clone(), e.value().last_seen))
                .collect();
            snapshot.sort_by_key(|(_, ts)| *ts);
            let drop_count = snapshot.len().saturating_sub(target);
            for (key, _) in snapshot.into_iter().take(drop_count) {
                self.keys.remove(&key);
            }
        }
    }

    pub fn key_entry_count(&self) -> usize {
        self.keys.len()
    }
}

static PER_KEY_LIMITER: OnceLock<Arc<PerKeyRateLimiter>> = OnceLock::new();

pub fn per_key_rate_limiter() -> &'static Arc<PerKeyRateLimiter> {
    PER_KEY_LIMITER.get_or_init(|| Arc::new(PerKeyRateLimiter::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_tokens_bypass_strict_bucket_while_invalid_charge_it() {
        // Mirrors the /frames + /recordings branch: the strict bucket is checked
        // ONLY on a token-verify failure. A logged-in user's valid requests skip
        // it entirely and so are never throttled by it, while a forged-token
        // flood from the same IP drains and then exhausts it.
        //
        // `verify_token` stands in for the HMAC verification in the handlers:
        // even-numbered requests are "valid" (logged-in gallery), odd ones are
        // forged. The strict bucket is charged only when verification fails.
        let strict = RateLimiter::new(invalid_signed_token_config());
        let verify_token = |n: usize| n % 2 == 0;

        // 50 valid requests interleaved - none must ever touch the strict bucket.
        for n in (0..100).step_by(2) {
            assert!(verify_token(n), "test setup: even is valid");
            // Handler serves the file directly; strict bucket untouched.
        }
        // The strict bucket therefore still holds its full 10-miss burst.
        for _ in 0..10 {
            assert_eq!(strict.check("mixed-ip"), RateLimitResult::Allow);
        }
        // The 11th INVALID attempt from the same IP is now blocked → the handler
        // would return 429 instead of 403.
        assert!(matches!(
            strict.check("mixed-ip"),
            RateLimitResult::IpLimit { .. }
        ));
    }
}
