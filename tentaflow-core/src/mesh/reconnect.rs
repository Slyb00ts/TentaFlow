// === File: reconnect.rs - event-driven reconnect manager with backoff + jitter ===

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::sleep_until;
use tracing::{debug, warn};

use crate::mesh::iroh_manager::IrohMeshManager;
use crate::mesh::peer_registry::{
    ConnectionStateTag, DialPath, NodeId, PeerDelta, PeerRegistry, StateTrigger,
    TransportHints,
};
use crate::net::iroh::pairing::PairingContactHints;

/// Maximum concurrent in-flight dials issued by the manager.
const MAX_CONCURRENT_DIALS: usize = 32;
/// Periodic safety-net rescan that re-queues peers stuck in Reconnecting
/// without an active timer (e.g. after a panic in a spawned dial task).
const IDLE_RESCAN_INTERVAL: Duration = Duration::from_secs(60);
/// Maximum jitter added on top of registry-supplied backoff_until.
const JITTER_MAX_MS: u64 = 1000;
/// After this many failures in a row the relay remembered for a peer gives way to
/// the one this node uses: the servers may have moved to another relay.
const RELAY_HINT_FAILURES: u32 = 2;

/// Drives reconnect logic by reacting to PeerDelta events from the registry.
/// Owns a timer wheel keyed on the wall-clock instant a dial should fire.
pub struct ReconnectManager {
    registry: Arc<PeerRegistry>,
    iroh: Arc<IrohMeshManager>,
    local_node_id_hex: String,
}

impl ReconnectManager {
    pub fn new(
        registry: Arc<PeerRegistry>,
        iroh: Arc<IrohMeshManager>,
        local_node_id_hex: String,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            iroh,
            local_node_id_hex,
        })
    }

    pub fn spawn(self: Arc<Self>) -> JoinHandle<()> {
        tokio::spawn(async move { self.run().await })
    }

    async fn run(self: Arc<Self>) {
        let mut rx = self.registry.subscribe();
        let mut idle_scan = tokio::time::interval(IDLE_RESCAN_INTERVAL);
        idle_scan.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut timers: BTreeMap<Instant, NodeId> = BTreeMap::new();
        let dial_semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_DIALS));

        // Initial rescan picks up trusted peers seeded into the registry
        // before the manager started.
        self.rescan_pending(&mut timers);

        loop {
            let next_timer_at = timers.keys().next().copied();
            tokio::select! {
                recv = rx.recv() => match recv {
                    Ok(delta) => self.handle_delta(delta, &mut timers),
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(lagged = n, "ReconnectManager: registry bus lagged, full rescan");
                        self.rescan_pending(&mut timers);
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = sleep_until_opt(next_timer_at) => {
                    while let Some((_, id)) = pop_due(&mut timers, Instant::now()) {
                        let perm = match dial_semaphore.clone().acquire_owned().await {
                            Ok(p) => p,
                            Err(_) => break,
                        };
                        let this = self.clone();
                        tokio::spawn(async move {
                            let _perm = perm;
                            this.try_dial(id).await;
                        });
                    }
                }
                _ = idle_scan.tick() => self.rescan_pending(&mut timers),
            }
        }
    }

    fn handle_delta(&self, delta: PeerDelta, timers: &mut BTreeMap<Instant, NodeId>) {
        match delta {
            PeerDelta::Discovered { node_id } => {
                if self.is_self(&node_id) {
                    return;
                }
                if !self.registry.is_connected(&node_id) {
                    schedule(timers, Instant::now(), node_id);
                }
            }
            PeerDelta::StateChanged { node_id, to, .. } => {
                if self.is_self(&node_id) {
                    return;
                }
                match to {
                    ConnectionStateTag::Reconnecting => {
                        if let Some(detail) = self.registry.snapshot_detail(&node_id) {
                            let when = detail
                                .retry
                                .next_attempt
                                .unwrap_or_else(Instant::now)
                                .checked_add(jitter())
                                .unwrap_or_else(Instant::now);
                            schedule(timers, when, node_id);
                        } else {
                            schedule(timers, Instant::now(), node_id);
                        }
                    }
                    ConnectionStateTag::Connected => {
                        timers.retain(|_, v| *v != node_id);
                    }
                    ConnectionStateTag::Offline => {
                        // Registry gave up; drop pending timer. A fresh
                        // Discovered (mDNS / pairing reload) will requeue.
                        timers.retain(|_, v| *v != node_id);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    async fn try_dial(self: Arc<Self>, id: NodeId) {
        if self.is_self(&id) {
            return;
        }
        // Asymetria: proaktywnie reconnectuje tylko węzeł z niższym node_id;
        // wyższy czeka na incoming (fallback po grace). Bez tego oba dialują
        // naraz → kolizje i spam tie-break.
        if !self.iroh.should_proactively_dial(&hex::encode(id)) {
            return;
        }
        let detail = self.registry.snapshot_detail(&id);
        self.registry.transition_state(
            &id,
            StateTrigger::DialStarted {
                via: DialPath::Direct,
            },
        );

        let id_hex = hex::encode(id);
        // The known addresses are tried every time, however often they failed: a
        // server that was switched off comes back where it was, and in a network
        // without mDNS, the DHT and a relay nothing else says where it is. iroh
        // asks its lookups in parallel, so an outdated address delays nobody.
        let result = match detail.as_ref() {
            Some(d) if !d.hints.addresses.is_empty() || d.hints.relay_url.is_some() => {
                let mut pairing = pairing_hints_from(&id_hex, &d.hints);
                if d.retry.attempts >= RELAY_HINT_FAILURES {
                    pairing.relay_url.clear();
                }
                self.iroh.connect_to_peer_with_hints(&pairing).await
            }
            _ => {
                let dummy = std::net::SocketAddr::from(([0u8, 0, 0, 0], 0));
                self.iroh.connect_to_peer(&id_hex, dummy).await
            }
        };

        match result {
            Ok(()) => {
                debug!(peer = %id_hex, "ReconnectManager: dial succeeded");
                // The actual DialOk transition is driven by the iroh event
                // loop (handle_peer_connected → peer_store shadow). The
                // manager only records the attempt; if the connection did
                // not actually come up, a TransportClosed/timeout will
                // bring us back into Reconnecting.
            }
            Err(e) => {
                let err_msg: Arc<str> = format!("{e:#}").into();
                debug!(peer = %id_hex, error = %err_msg, "ReconnectManager: dial failed");
                self.registry
                    .transition_state(&id, StateTrigger::DialFail { err: err_msg });
            }
        }
    }

    fn rescan_pending(&self, timers: &mut BTreeMap<Instant, NodeId>) {
        for s in self.registry.snapshot_summary() {
            if self.is_self(&s.node_id) {
                continue;
            }
            let needs_dial = matches!(
                s.conn_tag,
                ConnectionStateTag::Disconnected
                    | ConnectionStateTag::Reconnecting
                    | ConnectionStateTag::Offline
            );
            if !needs_dial {
                continue;
            }
            if timers.values().any(|v| *v == s.node_id) {
                continue;
            }
            let when = match s.conn_tag {
                ConnectionStateTag::Reconnecting => self
                    .registry
                    .snapshot_detail(&s.node_id)
                    .and_then(|d| d.retry.next_attempt)
                    .map(|t| t + jitter())
                    .unwrap_or_else(|| Instant::now() + Duration::from_secs(1)),
                _ => Instant::now() + Duration::from_secs(1),
            };
            schedule(timers, when, s.node_id);
        }
    }

    fn is_self(&self, id: &NodeId) -> bool {
        let hex_id = hex::encode(id);
        hex_id == self.local_node_id_hex
    }
}

fn schedule(timers: &mut BTreeMap<Instant, NodeId>, mut at: Instant, id: NodeId) {
    // Avoid colliding keys (BTreeMap is keyed on Instant - duplicates would
    // overwrite). Bump by 1ns until the slot is free.
    while timers.contains_key(&at) {
        at += Duration::from_nanos(1);
    }
    timers.insert(at, id);
}

fn pop_due(timers: &mut BTreeMap<Instant, NodeId>, now: Instant) -> Option<(Instant, NodeId)> {
    let key = *timers.range(..=now).next()?.0;
    timers.remove_entry(&key)
}

async fn sleep_until_opt(at: Option<Instant>) {
    match at {
        Some(t) => sleep_until(t.into()).await,
        None => std::future::pending::<()>().await,
    }
}

fn jitter() -> Duration {
    use rand::RngExt;
    Duration::from_millis(rand::rng().random_range(0..JITTER_MAX_MS))
}

fn pairing_hints_from(node_id_hex: &str, hints: &TransportHints) -> PairingContactHints {
    PairingContactHints {
        node_id: node_id_hex.to_string(),
        public_key_hex: String::new(),
        hostname: hints
            .hostname_dns
            .as_deref()
            .map(|s| s.to_string())
            .unwrap_or_default(),
        addresses: hints.addresses.iter().map(|a| a.to_string()).collect(),
        relay_url: hints
            .relay_url
            .as_deref()
            .map(|s| s.to_string())
            .unwrap_or_default(),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::SettingsCipher;
    use crate::mesh::iroh_manager::IrohMeshConfig;
    use crate::mesh::security::MeshSecurity;

    async fn server(security: &Arc<MeshSecurity>) -> (Arc<IrohMeshManager>, std::net::SocketAddr) {
        let address = std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|socket| socket.local_addr())
            .unwrap();
        let config = IrohMeshConfig {
            bind_addr: address,
            enable_lan_discovery: false,
            enable_dht_discovery: false,
            disable_portmapper: true,
            ..Default::default()
        };
        let manager = IrohMeshManager::new(config, security.clone())
            .await
            .unwrap();
        manager.start();
        (manager, address)
    }

    /// C17: a paired server that was off for longer than a few attempts is found
    /// again at the address known from pairing. Nothing else tells where it is in
    /// a network without mDNS, the DHT and a relay.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_known_address_outlives_failed_dials() {
        let security = || {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db = Arc::new(crate::db::Db::from_connection(conn));
            Arc::new(MeshSecurity::new(db, Arc::new(SettingsCipher::new(&[0u8; 32]))).unwrap())
        };
        let mut keys = [security(), security()];
        keys.sort_by_key(|key| key.ed25519_public_key_hex());
        let [ours, theirs] = &keys;
        for (one, other) in [(ours, theirs), (theirs, ours)] {
            one.trust_in_memory_for_test(&other.ed25519_public_key_hex(), &other.public_key_hex());
        }
        let peer_hex = theirs.ed25519_public_key_hex();
        let peer: NodeId = hex::decode(&peer_hex).unwrap().try_into().unwrap();
        let (_peer_server, address) = server(theirs).await;
        let (mesh, _) = server(ours).await;

        let registry = PeerRegistry::new(64);
        let hints = TransportHints {
            addresses: [address].into_iter().collect(),
            ..Default::default()
        };
        registry.upsert_discovered(peer, hints.clone());
        for _ in 0..5 {
            registry.transition_state(
                &peer,
                StateTrigger::DialStarted {
                    via: DialPath::Direct,
                },
            );
            registry.transition_state(
                &peer,
                StateTrigger::DialFail {
                    err: "it is switched off".into(),
                },
            );
        }
        let manager =
            ReconnectManager::new(registry.clone(), mesh.clone(), ours.ed25519_public_key_hex());
        tokio::time::timeout(Duration::from_secs(10), manager.try_dial(peer))
            .await
            .expect("the dial has no address to go to");
        assert!(mesh.is_connected(&peer_hex).await);
        assert_eq!(registry.snapshot_detail(&peer).unwrap().hints, hints);
    }
}
