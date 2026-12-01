// =============================================================================
// File: bus/bridge/backoff.rs - reconnect backoff and the clock the runtime uses
// =============================================================================
// PLAN-M5-MOSTKI section 3.4: 0.5 s, doubling, capped at 60 s, +-20 % jitter,
// reset after 30 s of stable work. Time comes from a `Clock` so the tests
// move it by hand (tokio's `test-util` is not enabled in this crate).
// =============================================================================

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const INITIAL: Duration = Duration::from_millis(500);
pub const CAP: Duration = Duration::from_secs(60);
pub const STABLE_AFTER: Duration = Duration::from_secs(30);
/// Three refusals in a row put the bridge in the access-refused state ...
pub const AUTH_REFUSALS_BEFORE_PAUSE: u32 = 3;
/// ... and it is tried once per this interval from then on.
pub const AUTH_RETRY: Duration = Duration::from_secs(10 * 60);

/// A monotonic clock the runtime asks the time of.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A clock a test moves by hand.
#[derive(Debug)]
pub struct ManualClock {
    base: Instant,
    offset_ms: AtomicU64,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self {
            base: Instant::now(),
            offset_ms: AtomicU64::new(0),
        }
    }
}

impl ManualClock {
    pub fn advance(&self, by: Duration) {
        self.offset_ms
            .fetch_add(by.as_millis() as u64, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.base + Duration::from_millis(self.offset_ms.load(Ordering::SeqCst))
    }
}

/// Exponential backoff with jitter. `jitter_unit` is the random source: a
/// value in `[0, 1)`, so a test can pin it.
///
/// "Stable" is measured on the connection, not on the failures: the curve
/// starts over when a failure comes after a connection that had been up for
/// `STABLE_AFTER` (`note_connected` marks the moment it came up). A single good
/// batch on a connection that keeps dropping does not shorten the next wait.
#[derive(Debug)]
pub struct Backoff {
    current: Duration,
    connected_at: Option<Instant>,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Backoff {
    pub fn new() -> Self {
        Self {
            current: INITIAL,
            connected_at: None,
        }
    }

    /// The connection is up as of `now`. Only the first call after a failure
    /// counts; the moment of a connect is not moved by later work.
    pub fn note_connected(&mut self, now: Instant) {
        self.connected_at.get_or_insert(now);
    }

    /// The wait before the next attempt; the one after is twice as long.
    pub fn next_delay(&mut self, now: Instant, jitter_unit: f64) -> Duration {
        if let Some(up_since) = self.connected_at.take() {
            if now.saturating_duration_since(up_since) >= STABLE_AFTER {
                self.current = INITIAL;
            }
        }
        let base = self.current;
        self.current = (self.current * 2).min(CAP);
        let factor = 0.8 + 0.4 * jitter_unit.clamp(0.0, 1.0);
        base.mul_f64(factor)
    }
}

/// A random value in `[0, 1)` for the jitter.
pub fn jitter_unit() -> f64 {
    rand::random::<f64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_doubles_from_half_a_second_up_to_the_cap_and_holds_it() {
        let clock = ManualClock::default();
        let mut b = Backoff::new();
        let mut seen = Vec::new();
        for _ in 0..12 {
            // Unit 0.5 = exactly the nominal delay. The clock moves by the wait
            // itself, as a pump that sleeps it would see.
            let delay = b.next_delay(clock.now(), 0.5);
            seen.push(delay.as_millis());
            clock.advance(delay);
        }
        assert_eq!(
            seen,
            vec![500, 1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000, 60000, 60000, 60000]
        );
    }

    #[test]
    fn jitter_stays_within_twenty_percent() {
        let clock = ManualClock::default();
        let low = Backoff::new().next_delay(clock.now(), 0.0);
        let high = Backoff::new().next_delay(clock.now(), 0.999_999);
        assert_eq!(low, Duration::from_millis(400));
        assert!(high <= Duration::from_millis(600) && high > Duration::from_millis(599));
    }

    #[test]
    fn a_connection_that_stayed_up_thirty_seconds_restarts_the_curve() {
        let clock = ManualClock::default();
        let mut b = Backoff::new();
        for _ in 0..5 {
            b.next_delay(clock.now(), 0.5);
        }
        b.note_connected(clock.now());
        clock.advance(STABLE_AFTER);
        assert_eq!(b.next_delay(clock.now(), 0.5), INITIAL);
        // Failing again at once continues from where the curve is.
        assert_eq!(b.next_delay(clock.now(), 0.5), INITIAL * 2);
    }

    #[test]
    fn a_short_lived_connection_or_a_late_note_does_not_restart_the_curve() {
        let clock = ManualClock::default();
        let mut b = Backoff::new();
        for _ in 0..3 {
            b.next_delay(clock.now(), 0.5);
        }
        b.note_connected(clock.now());
        clock.advance(Duration::from_secs(10));
        // More batches on the same connection do not move the moment it came up.
        b.note_connected(clock.now());
        clock.advance(Duration::from_secs(25));
        // 35 s since the connect: stable.
        assert_eq!(b.next_delay(clock.now(), 0.5), INITIAL);

        let mut b = Backoff::new();
        for _ in 0..3 {
            b.next_delay(clock.now(), 0.5);
        }
        b.note_connected(clock.now());
        clock.advance(Duration::from_secs(29));
        assert_eq!(b.next_delay(clock.now(), 0.5), INITIAL * 8);
    }
}
