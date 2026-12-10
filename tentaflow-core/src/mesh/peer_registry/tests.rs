// === File: peer_registry/tests.rs - pure state machine + registry unit tests ===

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::mesh::peer_registry::entry::RetryState;
use crate::mesh::peer_registry::state::{transition, ActivePath, ConnectionState, StateTrigger};

fn t0() -> Instant {
    Instant::now()
}

fn err(s: &str) -> Arc<str> {
    Arc::<str>::from(s)
}

fn dummy_path() -> ActivePath {
    ActivePath::Direct {
        addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 1), 9000)),
    }
}

#[test]
fn transition_reconnecting_to_offline_after_12_attempts() {
    let now = t0();
    let cur = ConnectionState::Reconnecting {
        since: now,
        attempt: 13,
        backoff_until: now + Duration::from_millis(1000),
        last_err: err("e"),
    };
    let r = transition(
        &cur,
        &RetryState {
            attempts: 13,
            ..Default::default()
        },
        &StateTrigger::LivenessTick {
            now: now + Duration::from_secs(1),
        },
        now + Duration::from_secs(1),
    );
    assert!(matches!(r.new_state, Some(ConnectionState::Offline { .. })));
}

#[test]
fn transition_transport_closed_with_stale_conn_id_ignored() {
    let now = t0();
    let cur = ConnectionState::Connected {
        since: now,
        path: dummy_path(),
        conn_id: 100,
    };
    let r = transition(
        &cur,
        &RetryState::default(),
        &StateTrigger::TransportClosed { conn_id: 42 },
        now,
    );
    assert!(r.new_state.is_none());
    assert!(r.side_effect.is_none());
}

// =============================================================================
// PR5: PersistenceWriter wiring + hydrate_from_db
// =============================================================================

// =============================================================================
// PR6a: pubkey field is required before peer_persisted UpsertEntry
// =============================================================================

