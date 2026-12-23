// =============================================================================
// Plik: auth/rate_limit.rs
// Opis: In-memory rate limiter dla logowania.
//       Mapa ograniczona do MAX_TRACKED_KEYS - ewikcja zamiast czyszczenia.
//
// A login is limited per name and address, and per name from everywhere. The
// second limit is high and does not hold for an address the account signed in
// from before: otherwise whoever keeps failing under somebody's name locks that
// person out of their own account.
// =============================================================================

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

const WINDOW_SECS: u64 = 60;
const MAX_TRACKED_KEYS: usize = 10_000;
/// Attempts a minute under one name: from one address, and from everywhere.
const MAX_FROM_ADDRESS: usize = 10;
const MAX_FROM_EVERYWHERE: usize = 100;

pub struct LoginRateLimiter {
    attempts: Mutex<HashMap<String, Vec<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self {
            attempts: Mutex::new(HashMap::new()),
        }
    }

    /// Sprawdza i rejestruje probe. Zwraca true jesli dozwolona, false gdy zablokowana.
    /// Bucket = `key`, max `max_attempts` w 60s window.
    pub fn check_and_record(&self, key: &str, max_attempts: usize) -> bool {
        let mut map = self.attempts.lock();
        let now = Instant::now();

        if map.len() >= MAX_TRACKED_KEYS && !map.contains_key(key) {
            Self::evict(&mut map, now);
        }

        let attempts = map.entry(key.to_string()).or_default();
        attempts.retain(|t| now.duration_since(*t).as_secs() < WINDOW_SECS);

        if attempts.is_empty() {
            map.remove(key);
            map.entry(key.to_string()).or_default().push(now);
            return true;
        }

        if attempts.len() >= max_attempts {
            return false;
        }

        attempts.push(now);
        true
    }

    /// Whether a login as `username` from `ip` may be checked now. `known_here`
    /// is asked only once the name is tried too often: whether its account
    /// signed in from this address before.
    pub fn admit_login(
        &self,
        username: &str,
        ip: Option<&str>,
        known_here: impl FnOnce() -> bool,
    ) -> bool {
        let here = format!("login:{}:{username}", ip.unwrap_or_default());
        self.check_and_record(&here, MAX_FROM_ADDRESS)
            && (self.check_and_record(&format!("name:{username}"), MAX_FROM_EVERYWHERE)
                || known_here())
    }

    /// Bounds memory under a unique-key flood without ever wiping live
    /// counters wholesale: a full reset would hand a brute-forcer a fresh
    /// budget against every account. Expired buckets go first; if the map is
    /// still full, the buckets with the fewest attempts are dropped, so a
    /// victim's saturated bucket outlives the single-attempt flood entries.
    fn evict(map: &mut HashMap<String, Vec<Instant>>, now: Instant) {
        map.retain(|_, attempts| {
            attempts.retain(|t| now.duration_since(*t).as_secs() < WINDOW_SECS);
            !attempts.is_empty()
        });
        if map.len() < MAX_TRACKED_KEYS {
            return;
        }
        let mut by_weight: Vec<(usize, String)> =
            map.iter().map(|(k, v)| (v.len(), k.clone())).collect();
        by_weight.sort_unstable();
        for (_, key) in by_weight.into_iter().take(MAX_TRACKED_KEYS / 10) {
            map.remove(&key);
        }
    }
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// Globalny rate limiter dla logowania (binary handler `auth_login`).
pub static LOGIN_RATE_LIMITER: LazyLock<LoginRateLimiter> = LazyLock::new(LoginRateLimiter::new);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_flood_does_not_reset_a_blocked_bucket() {
        let limiter = LoginRateLimiter::new();
        for _ in 0..10 {
            assert!(limiter.check_and_record("victim", 10));
        }
        assert!(!limiter.check_and_record("victim", 10));

        for i in 0..(MAX_TRACKED_KEYS * 2) {
            limiter.check_and_record(&format!("flood-{i}"), 10);
        }

        assert!(!limiter.check_and_record("victim", 10));
        assert!(limiter.attempts.lock().len() <= MAX_TRACKED_KEYS);
    }

    #[test]
    fn failing_under_a_name_does_not_lock_its_owner_out() {
        let limiter = LoginRateLimiter::new();
        for i in 0..1_000 {
            let from = format!("10.0.{}.{}", i / 250, i % 250);
            limiter.admit_login("anna", Some(&from), || false);
        }
        assert!(!limiter.admit_login("anna", Some("10.9.9.9"), || false));
        assert!(limiter.admit_login("anna", Some("192.168.1.5"), || true));
        assert!(limiter.admit_login("jan", Some("10.0.0.1"), || false));
    }

    #[test]
    fn one_address_gets_ten_attempts_a_minute_also_a_known_one() {
        let limiter = LoginRateLimiter::new();
        for _ in 0..10 {
            assert!(limiter.admit_login("anna", Some("10.0.0.1"), || true));
        }
        assert!(!limiter.admit_login("anna", Some("10.0.0.1"), || true));
        assert!(limiter.admit_login("anna", Some("10.0.0.2"), || true));
    }
}
