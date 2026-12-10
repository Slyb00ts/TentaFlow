// === File: liveness.rs - periodic liveness ticks driving registry transitions ===

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;

use crate::mesh::peer_registry::{ConnectionState, ConnectionStateTag, PeerRegistry, StateTrigger};

/// How often we walk the registry to check heartbeat ages.
const TICK_INTERVAL: Duration = Duration::from_secs(5);
/// Connected peer with no app heartbeat for this long is degraded.
const DEGRADE_AFTER: Duration = Duration::from_secs(15);
/// Degraded peer untouched for this long should be flipped to Reconnecting.
const RECONNECT_AFTER: Duration = Duration::from_secs(45);
/// Reconnecting peer stuck for this long is given up to Offline.
const OFFLINE_AFTER: Duration = Duration::from_secs(5 * 60);

/// Periodic scanner that translates "no heartbeat for N seconds" into
/// LivenessTick triggers. The state machine in peer_registry::state owns
/// the actual Connected→Degraded→Reconnecting→Offline transitions.
pub struct LivenessTask {
    registry: Arc<PeerRegistry>,
    tick_interval: Duration,
}

impl LivenessTask {
    pub fn new(registry: Arc<PeerRegistry>) -> Arc<Self> {
        Arc::new(Self {
            registry,
            tick_interval: TICK_INTERVAL,
        })
    }

    pub fn spawn(self: Arc<Self>) -> JoinHandle<()> {
        tokio::spawn(async move { self.run().await })
    }

    async fn run(self: Arc<Self>) {
        let mut interval = tokio::time::interval(self.tick_interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            self.scan_once();
        }
    }

    fn scan_once(&self) {
        let now = Instant::now();
        for shard_idx in 0..self.registry.shard_count() {
            for entry_arc in self.registry.shard_iter(shard_idx) {
                let (id, conn_tag, last_hb, since) = {
                    let e = entry_arc.read();
                    (
                        e.node_id,
                        ConnectionStateTag::from(&e.conn),
                        e.last_app_heartbeat,
                        conn_since(&e.conn),
                    )
                };

                let hb_age = last_hb.map(|t| now.saturating_duration_since(t));

                let needs_tick = match conn_tag {
                    ConnectionStateTag::Connected => match hb_age {
                        Some(d) => d >= DEGRADE_AFTER,
                        // No heartbeat has been recorded yet - only flip
                        // to Degraded once the connection itself has been
                        // up long enough that we should have seen one.
                        None => since
                            .map(|s| now.saturating_duration_since(s) >= DEGRADE_AFTER)
                            .unwrap_or(false),
                    },
                    ConnectionStateTag::Degraded => match hb_age {
                        Some(d) => d >= RECONNECT_AFTER,
                        None => since
                            .map(|s| now.saturating_duration_since(s) >= RECONNECT_AFTER)
                            .unwrap_or(true),
                    },
                    ConnectionStateTag::Reconnecting => since
                        .map(|s| now.saturating_duration_since(s) >= OFFLINE_AFTER)
                        .unwrap_or(false),
                    _ => false,
                };

                if needs_tick {
                    self.registry
                        .transition_state(&id, StateTrigger::LivenessTick { now });
                }
            }
        }
    }
}

fn conn_since(conn: &ConnectionState) -> Option<Instant> {
    match conn {
        ConnectionState::Connecting { since, .. }
        | ConnectionState::Connected { since, .. }
        | ConnectionState::Degraded { since, .. }
        | ConnectionState::Reconnecting { since, .. }
        | ConnectionState::Offline { since } => Some(*since),
        ConnectionState::Disconnected => None,
    }
}

