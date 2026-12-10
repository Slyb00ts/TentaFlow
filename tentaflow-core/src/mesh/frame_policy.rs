// =============================================================================
// File: mesh/frame_policy.rs
// Purpose: Security gate classification for mesh frames before app dispatch.
//          Defines which frame types are allowed pre-trust (handshake) and
//          which require an established trust relationship.
// =============================================================================

use tentaflow_protocol::mesh::{
    MESH_MSG_COMMAND, MESH_MSG_HEARTBEAT, MESH_MSG_HELLO, MESH_MSG_HMAC_KEYS_SYNC,
    MESH_MSG_KNOWN_PEERS, MESH_MSG_NODE_INFO, MESH_MSG_PAIRING_CONFIRM, MESH_MSG_PAIRING_REJECT,
    MESH_MSG_PAIRING_REQUEST, MESH_MSG_PROVIDER_CREDENTIALS_SYNC, MESH_MSG_SHARED_SECRETS_SYNC,
    MESH_MSG_TOPOLOGY_ANNOUNCE, MESH_MSG_TRUSTED_KEYS_SYNC, MESH_MSG_TRUST_REVOKED,
};

/// Returns `true` for frames that may be accepted from peers that are NOT yet
/// trusted. Currently only the three pairing handshake frames qualify.
///
/// Every other mesh frame (heartbeat, hello, node_info, models,
/// commands, trusted-keys sync, trust revoked, ...) MUST come
/// from a peer that is already in the trusted set; otherwise it must be
/// dropped before any application-level state is touched.
#[inline]
pub fn is_pre_trust_frame(frame_type: u8) -> bool {
    matches!(
        frame_type,
        MESH_MSG_PAIRING_REQUEST | MESH_MSG_PAIRING_CONFIRM | MESH_MSG_PAIRING_REJECT
    )
}

/// Ramki, ktore NIEZAUFANY peer wysyla sam z siebie, w kolko, bez naszego
/// udzialu: heartbeat i rozglaszanie obecnosci. Odrzucamy je tak samo jak
/// reszte, ale NIE zapisujemy audytu - kazde odrzucenie to byl jeden INSERT,
/// a jeden niesparowany wezel w LAN-ie potrafil urosnac `audit_log` do 1,1 mln
/// wierszy (98,5% tabeli) i baze do 6,3 GB. To nie jest sygnal bezpieczenstwa,
/// tylko szum discovery: wezel, ktorego nie sparowano, nadal sie rozglasza.
///
/// Proba wyslania czegokolwiek INNEGO przez niezaufanego peera (komenda,
/// forward, sync) to juz sygnal i ta zostaje audytowana.
pub fn is_discovery_noise_frame(frame_type: u8) -> bool {
    matches!(
        frame_type,
        MESH_MSG_HEARTBEAT | MESH_MSG_HELLO | MESH_MSG_NODE_INFO | MESH_MSG_KNOWN_PEERS
            | MESH_MSG_TOPOLOGY_ANNOUNCE
    )
}

/// Frames that change security or execution state on the receiver and are
/// therefore admitted at most once, inside the clock window. Telemetry,
/// discovery and ledger sync stay outside: they are high-volume, idempotent,
/// and must keep flowing from a node whose clock has drifted, so that the
/// node stays visible while its commands are refused.
#[inline]
pub fn is_replay_guarded_frame(frame_type: u8) -> bool {
    matches!(
        frame_type,
        MESH_MSG_COMMAND
            | MESH_MSG_TRUSTED_KEYS_SYNC
            | MESH_MSG_TRUST_REVOKED
            | MESH_MSG_HMAC_KEYS_SYNC
            | MESH_MSG_SHARED_SECRETS_SYNC
            | MESH_MSG_PROVIDER_CREDENTIALS_SYNC
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::mesh::*;

    #[test]
    fn state_changing_frames_are_replay_guarded_and_telemetry_is_not() {
        for guarded in [
            MESH_MSG_COMMAND,
            MESH_MSG_TRUSTED_KEYS_SYNC,
            MESH_MSG_TRUST_REVOKED,
            MESH_MSG_HMAC_KEYS_SYNC,
            MESH_MSG_SHARED_SECRETS_SYNC,
            MESH_MSG_PROVIDER_CREDENTIALS_SYNC,
        ] {
            assert!(is_replay_guarded_frame(guarded));
        }
        for open in [MESH_MSG_HEARTBEAT, MESH_MSG_SYNC_PUSH, MESH_MSG_PAIRING_CONFIRM] {
            assert!(!is_replay_guarded_frame(open));
        }
    }
}

#[cfg(test)]
mod noise_tests {
    use super::*;

    #[test]
    fn noise_frames_are_still_rejected_pre_trust() {
        // Not auditing them must not turn into accepting them.
        assert!(!is_pre_trust_frame(MESH_MSG_HEARTBEAT));
        assert!(!is_pre_trust_frame(MESH_MSG_HELLO));
    }
}
