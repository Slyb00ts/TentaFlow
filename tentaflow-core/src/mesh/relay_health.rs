// =============================================================================
// Plik: mesh/relay_health.rs
// Opis: Background task pingujacy serwer relay iroh co 30s i utrzymujacy
//       wspoldzielony stan (`Arc<RwLock<RelayHealth>>`) dla GUI. Status liczony
//       z ostatnich 3 wynikow + RTT: connected / degraded / unreachable.
//       Gdy `relay_url == None`, monitor wpisuje `disabled` i nie pinguje.
//       Gdy iroh sam jest polaczony z relay (jego widok home relay), relay jest
//       osiagalny bez wzgledu na wynik probki HTTP: ta idzie przez inny resolver
//       DNS niz iroh i potrafi zawiesc tam, gdzie iroh laczy sie bez problemu.
// =============================================================================

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::RelayUrl;
use parking_lot::RwLock;
use tokio_util::sync::CancellationToken;

/// Snapshot stanu relay widziany przez GUI. Aktualizowany co 30s przez
/// `spawn_relay_health_monitor`. `bind_addr_actual` jest wstrzykiwany przy
/// starcie i nie zmienia sie az do restartu mesh pipeline.
#[derive(Clone, Debug)]
pub struct RelayHealth {
    pub url: String,
    pub reachable: bool,
    pub rtt_ms: Option<u32>,
    pub last_check_unix_secs: i64,
    pub last_success_unix_secs: Option<i64>,
    pub status: String,
    pub bind_addr_actual: String,
}

impl RelayHealth {
    /// Stan poczatkowy gdy relay jest wlaczony — jeszcze nie pingowany.
    pub fn initial_pending(url: String, bind_addr_actual: String) -> Self {
        Self {
            url,
            reachable: false,
            rtt_ms: None,
            last_check_unix_secs: 0,
            last_success_unix_secs: None,
            status: "unreachable".to_string(),
            bind_addr_actual,
        }
    }

    /// Stan gdy nie skonfigurowano custom relay (uzywany jest preset N0 albo
    /// brak relay). GUI dostaje pusty URL i status `disabled`.
    pub fn disabled(bind_addr_actual: String) -> Self {
        Self {
            url: String::new(),
            reachable: false,
            rtt_ms: None,
            last_check_unix_secs: 0,
            last_success_unix_secs: None,
            status: "disabled".to_string(),
            bind_addr_actual,
        }
    }
}

/// Interwal pingow + timeout pojedynczej proby. 5s timeout zostawia margines
/// dla wolnych laczy bez blokowania interwalu pingow.
const PING_INTERVAL: Duration = Duration::from_secs(30);
const PING_TIMEOUT: Duration = Duration::from_secs(5);

/// Prog "degraded" — gdy RTT przekracza 200ms ale relay odpowiada, GUI pokaze
/// pomarancz zamiast zielonej kropki.
const DEGRADED_RTT_MS: u32 = 200;

/// Iroh-relay reaguje GET'em na root path roznymi statusami w zaleznosci od
/// wersji (200/204/426/upgrade-required). Wystarczy ze TCP+TLS handshake +
/// HTTP response sie odbedzie — wszystko inne traktujemy jako "live".
fn probe_url(base: &str) -> String {
    base.trim_end_matches('/').to_string() + "/"
}

/// Czy iroh ma w tej chwili polaczenie z relay (jego home relay).
pub type HomeRelayView = Arc<dyn Fn() -> bool + Send + Sync>;

/// Wynik jednej rundy: czy relay jest osiagalny i ile trwala probka HTTP,
/// jesli sie udala. Gdy iroh jest polaczony, wynik probki HTTP nie ma
/// znaczenia dla osiagalnosci (inny resolver niz iroh); RTT bierzemy z niej
/// tylko gdy sie udala.
fn judge(iroh_connected: bool, http_rtt_ms: Option<u32>) -> (bool, Option<u32>) {
    (iroh_connected || http_rtt_ms.is_some(), http_rtt_ms)
}

/// Spawnuje tokio task ktory co `PING_INTERVAL` pinguje relay i aktualizuje
/// `state`. Cancellation token zatrzymuje petle czysto przy shutdownie. Gdy
/// `relay_url == None`, task ustawia `disabled` raz i konczy sie — nie ma co
/// pingowac. `iroh_view` to widok polaczenia iroh z relay (None gdy mesh sie
/// nie uruchomil: wtedy liczy sie sama probka HTTP).
pub fn spawn_relay_health_monitor(
    relay_url: Option<RelayUrl>,
    bind_addr_actual: String,
    state: Arc<RwLock<RelayHealth>>,
    shutdown: CancellationToken,
    iroh_view: Option<HomeRelayView>,
) {
    let Some(url) = relay_url else {
        *state.write() = RelayHealth::disabled(bind_addr_actual);
        tracing::info!("relay health monitor: disabled (brak skonfigurowanego relay)");
        return;
    };

    let url_str = url.to_string();
    *state.write() = RelayHealth::initial_pending(url_str.clone(), bind_addr_actual.clone());

    let probe_target = probe_url(&url_str);
    let client = match reqwest::Client::builder().timeout(PING_TIMEOUT).build() {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(error = %err, "relay health monitor: nie udalo sie zbudowac reqwest client");
            return;
        }
    };

    tokio::spawn(async move {
        // Slidng window 3 ostatnich wynikow (true=ok, false=fail) do kalkulacji
        // statusu degraded/unreachable. 3 z rzedu fail = unreachable.
        let mut window: VecDeque<bool> = VecDeque::with_capacity(3);
        let mut last_status = String::new();

        loop {
            let started = Instant::now();
            let now_secs = chrono::Utc::now().timestamp();
            let result = client.get(&probe_target).send().await;
            let http_rtt_ms = result
                .is_ok()
                .then(|| started.elapsed().as_millis().min(u32::MAX as u128) as u32);
            let iroh_connected = iroh_view.as_ref().is_some_and(|view| view());
            let (success, rtt) = judge(iroh_connected, http_rtt_ms);
            let rtt_ms = rtt.unwrap_or(0);

            window.push_back(success);
            while window.len() > 3 {
                window.pop_front();
            }

            let consecutive_fails = window.iter().rev().take_while(|ok| !**ok).count();
            let any_fail_in_window = window.iter().any(|ok| !ok);

            let new_status = if !success && consecutive_fails >= 3 {
                "unreachable"
            } else if !success {
                "degraded"
            } else if any_fail_in_window || rtt.is_some_and(|ms| ms > DEGRADED_RTT_MS) {
                "degraded"
            } else {
                "connected"
            };

            {
                let mut guard = state.write();
                guard.last_check_unix_secs = now_secs;
                guard.status = new_status.to_string();
                if success {
                    guard.reachable = true;
                    guard.rtt_ms = rtt;
                    guard.last_success_unix_secs = Some(now_secs);
                } else {
                    guard.reachable = false;
                    guard.rtt_ms = None;
                }
            }

            if last_status != new_status {
                match &result {
                    Ok(resp) => tracing::info!(
                        status = new_status,
                        rtt_ms,
                        http = resp.status().as_u16(),
                        url = %probe_target,
                        "relay health check"
                    ),
                    Err(err) => tracing::info!(
                        status = new_status,
                        error = %err,
                        url = %probe_target,
                        "relay health check"
                    ),
                }
                last_status = new_status.to_string();
            }

            tokio::select! {
                _ = shutdown.cancelled() => {
                    tracing::debug!("relay health monitor: shutdown");
                    return;
                }
                _ = tokio::time::sleep(PING_INTERVAL) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_state_has_empty_url_and_disabled_status() {
        let h = RelayHealth::disabled("0.0.0.0:8090".to_string());
        assert_eq!(h.url, "");
        assert_eq!(h.status, "disabled");
        assert!(!h.reachable);
        assert!(h.rtt_ms.is_none());
        assert_eq!(h.bind_addr_actual, "0.0.0.0:8090");
    }

    #[test]
    fn initial_pending_carries_url_and_unreachable_status() {
        let h = RelayHealth::initial_pending(
            "https://relay.example/".to_string(),
            "192.168.1.10:8090".to_string(),
        );
        assert_eq!(h.url, "https://relay.example/");
        assert_eq!(h.status, "unreachable");
        assert_eq!(h.bind_addr_actual, "192.168.1.10:8090");
    }

    /// Relay, z ktorym iroh jest polaczony, nie jest „unreachable”, nawet gdy
    /// osobna probka HTTP (inny resolver DNS) zawodzi.
    #[test]
    fn a_relay_iroh_is_connected_to_is_reachable_though_the_http_probe_failed() {
        assert_eq!(judge(true, None), (true, None));
        assert_eq!(judge(true, Some(12)), (true, Some(12)));
        assert_eq!(judge(false, Some(12)), (true, Some(12)));
        assert_eq!(judge(false, None), (false, None));
    }

    /// Cala petla: probka HTTP do adresu, ktory nie odpowiada, a iroh
    /// polaczony — status „connected”, nie „unreachable”.
    #[tokio::test]
    async fn the_monitor_reports_connected_when_iroh_is_though_the_probe_cannot_resolve() {
        let state = Arc::new(RwLock::new(RelayHealth::initial_pending(
            "https://relay.invalid/".to_string(),
            "127.0.0.1:0".to_string(),
        )));
        let shutdown = CancellationToken::new();
        let view: HomeRelayView = Arc::new(|| true);
        spawn_relay_health_monitor(
            Some("https://relay.invalid".parse().expect("relay url")),
            "127.0.0.1:0".to_string(),
            state.clone(),
            shutdown.clone(),
            Some(view),
        );
        let settled = tokio::time::timeout(Duration::from_secs(10), async {
            while state.read().last_check_unix_secs == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        shutdown.cancel();
        assert!(settled.is_ok(), "the monitor never ran a check");
        let health = state.read().clone();
        assert!(health.reachable);
        assert_eq!(health.status, "connected");
    }

    /// Bez widoku iroh liczy sie sama probka HTTP, jak dotad.
    #[tokio::test]
    async fn without_an_iroh_view_a_failing_probe_still_counts_against_the_relay() {
        let state = Arc::new(RwLock::new(RelayHealth::initial_pending(
            "https://relay.invalid/".to_string(),
            "127.0.0.1:0".to_string(),
        )));
        let shutdown = CancellationToken::new();
        spawn_relay_health_monitor(
            Some("https://relay.invalid".parse().expect("relay url")),
            "127.0.0.1:0".to_string(),
            state.clone(),
            shutdown.clone(),
            None,
        );
        let settled = tokio::time::timeout(Duration::from_secs(10), async {
            while state.read().last_check_unix_secs == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        shutdown.cancel();
        assert!(settled.is_ok(), "the monitor never ran a check");
        assert!(!state.read().reachable);
    }

    #[test]
    fn probe_url_normalizes_trailing_slash() {
        assert_eq!(probe_url("https://relay.example"), "https://relay.example/");
        assert_eq!(
            probe_url("https://relay.example/"),
            "https://relay.example/"
        );
        assert_eq!(
            probe_url("https://relay.example///"),
            "https://relay.example/"
        );
    }
}
