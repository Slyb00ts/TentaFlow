// =============================================================================
// Plik: services/runtime/circuit_breaker.rs
// Opis: Implementacja wzorca Circuit Breaker dla ochrony przed kaskadowymi
//       awariami backendow. Kazdy backend ma wlasny circuit breaker monitorujacy
//       bledy i automatycznie przelaczajacy sie miedzy stanami:
//       CLOSED (zdrowy) -> OPEN (padl) -> HALF_OPEN (test recovery).
// =============================================================================

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// Stan circuit breakera
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    /// Zamkniety - normalny ruch, monitorujemy bledy
    Closed,

    /// Otwarty - backend padl, odrzucamy requesty (fail-fast)
    Open,

    /// Polotwarty - testujemy czy backend sie naprawil
    HalfOpen,
}

/// Konfiguracja circuit breakera
#[derive(Debug, Clone)]
pub struct CircuitBreakerConfig {
    /// Ile bledow zanim circuit sie otworzy (CLOSED -> OPEN)
    pub threshold: u32,

    /// Czas w stanie OPEN przed przejsciem do HALF_OPEN (milisekundy)
    pub timeout_ms: u64,

    /// Ile requestow przepuscic w HALF_OPEN dla testu (zazwyczaj 1)
    pub half_open_max_calls: u32,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            threshold: 5,
            timeout_ms: 60_000, // 60 sekund
            half_open_max_calls: 1,
        }
    }
}

/// Wewnetrzny stan circuit breakera (chroniony Mutex)
#[derive(Debug)]
struct CircuitBreakerState {
    /// Aktualny stan
    state: CircuitState,

    /// Licznik bledow (CLOSED state)
    error_count: u32,

    /// Licznik requestow w HALF_OPEN state
    half_open_calls: u32,

    /// Bumped whenever `half_open_calls` is reset, so a [`CallGuard`] that
    /// outlives its half-open phase cannot give back a probe of a later one.
    half_open_epoch: u64,

    /// Timestamp ostatniego przejscia do OPEN
    opened_at: Option<Instant>,
}

/// Returned by [`CircuitBreaker::admit`]; see there.
#[must_use = "dropping the guard gives a half-open probe back"]
pub struct CallGuard {
    probe: Option<(CircuitBreaker, u64)>,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        let Some((breaker, epoch)) = self.probe.take() else {
            return;
        };
        let mut state = breaker.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.state == CircuitState::HalfOpen
            && state.half_open_epoch == epoch
            && state.half_open_calls > 0
        {
            state.half_open_calls -= 1;
        }
    }
}

/// Circuit Breaker - wzorzec odpornosci dla backendow
///
/// Thread-safe implementacja (Arc<Mutex<...>>) dla concurrent access.
#[derive(Debug, Clone)]
pub struct CircuitBreaker {
    state: Arc<Mutex<CircuitBreakerState>>,
    backend_name: Arc<str>,
    config: CircuitBreakerConfig,
    /// Obliczony raz z config.timeout_ms
    timeout: Duration,
}

impl CircuitBreaker {
    /// Tworzy nowy circuit breaker z konfiguracja
    ///
    /// Parametry:
    /// - backend_name: Nazwa backendu (dla logowania)
    /// - config: Konfiguracja circuit breakera
    ///
    /// Zwraca: Nowy circuit breaker w stanie CLOSED
    pub fn new(backend_name: impl Into<Arc<str>>, config: CircuitBreakerConfig) -> Self {
        let backend_name: Arc<str> = backend_name.into();
        let timeout = Duration::from_millis(config.timeout_ms);
        debug!(
            "Circuit breaker utworzony dla '{}' (threshold: {}, timeout: {}ms)",
            backend_name, config.threshold, config.timeout_ms
        );

        Self {
            state: Arc::new(Mutex::new(CircuitBreakerState {
                state: CircuitState::Closed,
                error_count: 0,
                half_open_calls: 0,
                half_open_epoch: 0,
                opened_at: None,
            })),
            backend_name,
            config,
            timeout,
        }
    }

    /// Sprawdza czy mozna wykonac request (czy circuit pozwala)
    ///
    /// Algorytm:
    /// 1. CLOSED -> zawsze pozwol
    /// 2. OPEN -> sprawdz timeout, jesli uplynal -> HALF_OPEN, w przeciwnym razie odrzuc
    /// 3. HALF_OPEN -> pozwol jesli nie przekroczono limitu testowych requestow
    ///
    /// Zwraca: true jesli mozna wykonac request, false jesli circuit jest OPEN
    pub fn can_execute(&self) -> bool {
        self.decide().0
    }

    /// Like [`Self::can_execute`], for a caller that is about to send a request:
    /// the returned guard owns the half-open probe the call may have taken, and
    /// gives it back when dropped without a result (`record_success` /
    /// `record_failure`). A call that ends in a way that reports neither (a 4xx,
    /// a parse error, a cancelled future, a stream) would otherwise keep the
    /// probe forever, and half-open has no timer to get out of that.
    pub fn admit(&self) -> Option<CallGuard> {
        let (allowed, probe_epoch) = self.decide();
        allowed.then(|| CallGuard {
            probe: probe_epoch.map(|epoch| (self.clone(), epoch)),
        })
    }

    /// `(allowed, epoch of the half-open phase whose probe this call consumed)`.
    fn decide(&self) -> (bool, Option<u64>) {
        // Zbieramy dane i decyzje wewnatrz locka, logujemy po zwolnieniu
        enum LogAction {
            None,
            OpenToHalfOpen,
            OpenRemaining(u128),
            OpenNoTimestamp,
            HalfOpenTest(u32, u32),
            HalfOpenLimit,
        }

        let mut probe_epoch = None;
        let (result, log_action) = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());

            match state.state {
                CircuitState::Closed => (true, LogAction::None),

                CircuitState::Open => {
                    if let Some(opened_at) = state.opened_at {
                        let elapsed = opened_at.elapsed();

                        if elapsed >= self.timeout {
                            state.state = CircuitState::HalfOpen;
                            state.half_open_calls = 0;
                            state.half_open_epoch += 1;
                            (true, LogAction::OpenToHalfOpen)
                        } else {
                            let remaining = (self.timeout - elapsed).as_millis();
                            (false, LogAction::OpenRemaining(remaining))
                        }
                    } else {
                        state.state = CircuitState::Closed;
                        state.error_count = 0;
                        (true, LogAction::OpenNoTimestamp)
                    }
                }

                CircuitState::HalfOpen => {
                    if state.half_open_calls < self.config.half_open_max_calls {
                        state.half_open_calls += 1;
                        probe_epoch = Some(state.half_open_epoch);
                        let calls = state.half_open_calls;
                        (
                            true,
                            LogAction::HalfOpenTest(calls, self.config.half_open_max_calls),
                        )
                    } else {
                        (false, LogAction::HalfOpenLimit)
                    }
                }
            }
        };

        match log_action {
            LogAction::None => {}
            LogAction::OpenToHalfOpen => {
                info!(
                    "Circuit breaker '{}': OPEN -> HALF_OPEN (timeout uplynal)",
                    self.backend_name
                );
            }
            LogAction::OpenRemaining(ms) => {
                debug!(
                    "Circuit breaker '{}': OPEN - odrzucam request ({}ms pozostalo)",
                    self.backend_name, ms
                );
            }
            LogAction::OpenNoTimestamp => {
                warn!(
                    "Circuit breaker '{}': OPEN ale brak opened_at - resetuje do CLOSED",
                    self.backend_name
                );
            }
            LogAction::HalfOpenTest(calls, max) => {
                debug!(
                    "Circuit breaker '{}': HALF_OPEN - testowy request {}/{}",
                    self.backend_name, calls, max
                );
            }
            LogAction::HalfOpenLimit => {
                debug!(
                    "Circuit breaker '{}': HALF_OPEN - limit testowych requestow przekroczony",
                    self.backend_name
                );
            }
        }

        (result, probe_epoch)
    }

    /// Rejestruje sukces requestu
    ///
    /// Algorytm:
    /// - CLOSED -> reset error_count do 0
    /// - HALF_OPEN -> przejdz do CLOSED (backend sie naprawil)
    /// - OPEN -> nie powinno sie zdarzyc (request nie powinien byc wykonany)
    pub fn record_success(&self) {
        let log_action = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());

            match state.state {
                CircuitState::Closed => {
                    if state.error_count > 0 {
                        let prev = state.error_count;
                        state.error_count = 0;
                        Some(("debug_reset", prev))
                    } else {
                        None
                    }
                }

                CircuitState::HalfOpen => {
                    state.state = CircuitState::Closed;
                    state.error_count = 0;
                    state.half_open_calls = 0;
                    state.half_open_epoch += 1;
                    state.opened_at = None;
                    Some(("half_open_closed", 0))
                }

                CircuitState::Open => Some(("open_unexpected", 0)),
            }
        };

        match log_action {
            Some(("debug_reset", prev)) => {
                debug!(
                    "Circuit breaker '{}': sukces - resetuje error count ({} -> 0)",
                    self.backend_name, prev
                );
            }
            Some(("half_open_closed", _)) => {
                info!(
                    "Circuit breaker '{}': HALF_OPEN -> CLOSED (backend naprawiony)",
                    self.backend_name
                );
            }
            Some(("open_unexpected", _)) => {
                warn!(
                    "Circuit breaker '{}': sukces w stanie OPEN (nie powinno sie zdarzyc)",
                    self.backend_name
                );
            }
            _ => {}
        }
    }

    /// Rejestruje blad requestu
    ///
    /// Algorytm:
    /// - CLOSED -> error_count++, jesli >= threshold -> OPEN
    /// - HALF_OPEN -> przejdz do OPEN (backend nadal nie dziala)
    /// - OPEN -> nie powinno sie zdarzyc
    pub fn record_failure(&self) {
        enum FailLog {
            ClosedError(u32, u32),
            ClosedToOpen(u32),
            HalfOpenToOpen,
            OpenUnexpected,
        }

        let log_action = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());

            match state.state {
                CircuitState::Closed => {
                    state.error_count += 1;
                    let count = state.error_count;
                    let threshold = self.config.threshold;

                    if count >= threshold {
                        state.state = CircuitState::Open;
                        state.opened_at = Some(Instant::now());
                        FailLog::ClosedToOpen(count)
                    } else {
                        FailLog::ClosedError(count, threshold)
                    }
                }

                CircuitState::HalfOpen => {
                    state.state = CircuitState::Open;
                    state.half_open_calls = 0;
                    state.half_open_epoch += 1;
                    state.opened_at = Some(Instant::now());
                    FailLog::HalfOpenToOpen
                }

                CircuitState::Open => FailLog::OpenUnexpected,
            }
        };

        match log_action {
            FailLog::ClosedError(count, threshold) => {
                debug!(
                    "Circuit breaker '{}': blad {}/{}",
                    self.backend_name, count, threshold
                );
            }
            FailLog::ClosedToOpen(count) => {
                warn!(
                    "Circuit breaker '{}': CLOSED -> OPEN (threshold przekroczony: {} bledow)",
                    self.backend_name, count
                );
            }
            FailLog::HalfOpenToOpen => {
                warn!(
                    "Circuit breaker '{}': HALF_OPEN -> OPEN (testowy request failed)",
                    self.backend_name
                );
            }
            FailLog::OpenUnexpected => {
                warn!(
                    "Circuit breaker '{}': blad w stanie OPEN (nie powinno sie zdarzyc)",
                    self.backend_name
                );
            }
        }
    }

    /// Zwraca aktualny stan circuit breakera
    pub fn state(&self) -> CircuitState {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).state
    }

    /// Zwraca aktualny error count (tylko dla CLOSED)
    pub fn error_count(&self) -> u32 {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .error_count
    }

    /// Resetuje circuit breaker do stanu CLOSED (force reset)
    ///
    /// Uzywane do manualnego resetu (np. po restarcie backendu)
    pub fn reset(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.state = CircuitState::Closed;
            state.error_count = 0;
            state.half_open_calls = 0;
            state.half_open_epoch += 1;
            state.opened_at = None;
        };
        info!(
            "Circuit breaker '{}': force reset do CLOSED",
            self.backend_name
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn half_open_breaker() -> CircuitBreaker {
        let cb = CircuitBreaker::new(
            "t".to_string(),
            CircuitBreakerConfig {
                threshold: 1,
                timeout_ms: 10,
                half_open_max_calls: 1,
            },
        );
        cb.record_failure();
        thread::sleep(Duration::from_millis(30));
        // The first call after the timeout moves OPEN -> HALF_OPEN.
        drop(cb.admit().expect("moves to half-open"));
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        cb
    }

    #[test]
    fn a_late_guard_cannot_free_a_probe_of_a_later_half_open_phase() {
        let cb = half_open_breaker();
        let stale = cb.admit().unwrap();
        cb.record_failure(); // reopens
        thread::sleep(Duration::from_millis(30));
        drop(cb.admit().expect("half-open again"));
        let current = cb.admit().expect("the new probe");
        drop(stale);
        assert!(cb.admit().is_none(), "the new probe is still out");
        drop(current);
    }
}
