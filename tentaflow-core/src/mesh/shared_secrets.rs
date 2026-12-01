// =============================================================================
// File: mesh/shared_secrets.rs
// Purpose: Replication of fleet-wide secret settings (`hf_token`, `ngc_api_key`,
//          `api_key_pepper`) between trusted nodes, and of the per-organization
//          keys of hashed bus fields (`bus::field_hash_key`, TentaBus F4 B7).
//          Each secret travels sealed for the one peer that receives it and
//          never enters the sync ledger, whose operation bodies are stored and
//          relayed in plaintext.
// =============================================================================

use anyhow::Result;
use tentaflow_protocol::mesh::{
    BusBridgeSecretEntry, BusHashKeyEntry, SharedSecretEntry, SharedSecretsSyncPayload,
};
use tracing::warn;
use zeroize::Zeroizing;

use crate::bus::field_hash_key::{FieldHashKeyVersion, FieldHashKeys};
use crate::db::repository::{self, SharedSecretVersion};
use crate::mesh::security::MeshSecurity;
use crate::sync::ledger::HybridLogicalTimestamp;

/// A version stamped further ahead than the clock window would win every later
/// comparison, so one bad frame could pin a secret for good.
const MAX_VERSION_LEAD_MS: i64 = 120_000;

/// Longest organization id a hash key frame may name.
const MAX_ORG_ID_BYTES: usize = 128;

/// Binds a sealed value to the setting and version it belongs to.
fn seal_context(key: &str, hlc: &HybridLogicalTimestamp) -> Vec<u8> {
    format!(
        "shared-secret|{key}|{}|{}|{}",
        hlc.wall_time_ms, hlc.logical, hlc.node_id
    )
    .into_bytes()
}

/// Binds a sealed hash key to the organization and version it belongs to.
fn hash_key_seal_context(org_id: &str, key_version: i64, rotated_at_ms: i64) -> Vec<u8> {
    format!("bus-hash-key|{org_id}|{key_version}|{rotated_at_ms}").into_bytes()
}

/// Binds a sealed bridge secret to the bridge, the name and the version.
fn bridge_secret_seal_context(
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
    hlc: &HybridLogicalTimestamp,
) -> Vec<u8> {
    format!(
        "bus-bridge-secret-seal|{instance_id}|{org_id}|{bridge_id}|{name}|{}|{}|{}",
        hlc.wall_time_ms, hlc.logical, hlc.node_id
    )
    .into_bytes()
}

/// The bridge secrets `peer_node_id` may hold: those of bridges of an instance
/// of which the peer holds a partition (leader, replica or ISR member of any).
/// The set is read at send time, so a node that gains a partition (a new
/// replica, a leader transfer) receives the secrets on the next round with no
/// manual step. A node that loses all its partitions of an instance simply
/// stops being sent new ones; what it already holds is not wiped (it hosted the
/// bridge, and the secret is bound to it by the bridge row, which goes with the
/// bridge).
fn bridge_secret_entries(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Vec<BusBridgeSecretEntry>> {
    use crate::bus::bridge::store::secret_context;
    let mut hosts: std::collections::HashMap<(String, String), bool> =
        std::collections::HashMap::new();
    let mut out = Vec::new();
    for row in repository::bus_bridges::bus_bridge_secret_list_all(&security.db)? {
        let hosted_key = (row.instance_id.clone(), row.org_id.clone());
        let hosted = match hosts.get(&hosted_key) {
            Some(hosted) => *hosted,
            None => {
                let hosted = repository::bus_bridges::bus_instance_nodes(
                    &security.db,
                    &row.instance_id,
                    &row.org_id,
                )?
                .contains(peer_node_id);
                hosts.insert(hosted_key, hosted);
                hosted
            }
        };
        if !hosted {
            continue;
        }
        // Never a secret of a bridge this node does not hold itself.
        if repository::bus_bridges::bus_bridge_get(
            &security.db,
            &row.instance_id,
            &row.org_id,
            &row.bridge_id,
        )?
        .is_none()
        {
            continue;
        }
        let sealed = match &row.encrypted_value {
            None => Vec::new(),
            Some(encrypted) => {
                let opened = match security.settings_cipher().decrypt_bound(
                    encrypted,
                    &secret_context(&row.instance_id, &row.org_id, &row.bridge_id, &row.name),
                ) {
                    Ok(opened) if opened.bound => Zeroizing::new(opened.value),
                    _ => {
                        warn!(bridge = %row.bridge_id, name = %row.name, "shared secrets: bridge secret cannot be opened, not sent");
                        continue;
                    }
                };
                security.seal_for_peer(
                    peer_node_id,
                    &bridge_secret_seal_context(
                        &row.instance_id,
                        &row.org_id,
                        &row.bridge_id,
                        &row.name,
                        &row.hlc,
                    ),
                    opened.as_bytes(),
                )?
            }
        };
        out.push(BusBridgeSecretEntry {
            instance_id: row.instance_id,
            org_id: row.org_id,
            bridge_id: row.bridge_id,
            name: row.name,
            hlc_wall_ms: row.hlc.wall_time_ms,
            hlc_logical: row.hlc.logical,
            hlc_node: row.hlc.node_id,
            cleared: row.encrypted_value.is_none(),
            sealed,
        });
    }
    Ok(out)
}

fn hash_keys(security: &MeshSecurity) -> FieldHashKeys {
    FieldHashKeys::new(security.db.clone(), security.settings_cipher().clone())
}

/// Every secret this node holds, sealed for `peer_node_id`. `None` when there is
/// nothing to send.
pub fn build_for_peer(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Option<SharedSecretsSyncPayload>> {
    let secrets = repository::list_shared_secret_versions(&security.db, security.settings_cipher())?;
    let mut entries = Vec::with_capacity(secrets.len());
    for secret in secrets {
        let sealed = security.seal_for_peer(
            peer_node_id,
            &seal_context(&secret.key, &secret.hlc),
            secret.value.as_bytes(),
        )?;
        entries.push(SharedSecretEntry {
            key: secret.key,
            hlc_wall_ms: secret.hlc.wall_time_ms,
            hlc_logical: secret.hlc.logical,
            hlc_node: secret.hlc.node_id,
            sealed,
        });
    }
    let mut bus_hash_keys = Vec::new();
    // A table of hash keys that cannot be listed must not take the fleet's
    // other secrets down with it: they go out without the keys.
    let exported = match hash_keys(security).export() {
        Ok(keys) => keys,
        Err(e) => {
            warn!(peer = %peer_node_id, "shared secrets: hash keys not sent: {e}");
            Vec::new()
        }
    };
    for key in exported {
        let sealed = security.seal_for_peer(
            peer_node_id,
            &hash_key_seal_context(&key.org_id, key.key_version, key.rotated_at_ms),
            key.key_hex.as_bytes(),
        )?;
        bus_hash_keys.push(BusHashKeyEntry {
            org_id: key.org_id,
            key_version: key.key_version,
            created_at_ms: key.created_at_ms,
            rotated_at_ms: key.rotated_at_ms,
            sealed,
        });
    }
    let bus_bridge_secrets = match bridge_secret_entries(security, peer_node_id) {
        Ok(entries) => entries,
        Err(e) => {
            warn!(peer = %peer_node_id, "shared secrets: bridge secrets not sent: {e}");
            Vec::new()
        }
    };
    Ok(
        (!entries.is_empty() || !bus_hash_keys.is_empty() || !bus_bridge_secrets.is_empty())
            .then_some(SharedSecretsSyncPayload {
                entries,
                bus_hash_keys,
                bus_bridge_secrets,
            }),
    )
}

/// Only the bridge secrets `peer_node_id` may hold, for the periodic
/// anti-entropy push (the fleet secrets and hash keys travel on connect and on
/// change). `None` when there is nothing to send.
pub fn build_bridge_secrets_for_peer(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Option<SharedSecretsSyncPayload>> {
    let bus_bridge_secrets = bridge_secret_entries(security, peer_node_id)?;
    Ok((!bus_bridge_secrets.is_empty()).then_some(SharedSecretsSyncPayload {
        entries: Vec::new(),
        bus_hash_keys: Vec::new(),
        bus_bridge_secrets,
    }))
}

/// Adopts the entries of a frame from `sender_node_id` that are newer than what
/// this node holds, and returns how many were adopted (secrets and hash keys).
///
/// Only an operator may change a fleet secret. A node trusted transitively still
/// receives secrets, but what it sends is ignored until an admin promotes it -
/// otherwise any such node could replace the API-key pepper for the whole fleet.
pub fn ingest(
    security: &MeshSecurity,
    sender_node_id: &str,
    payload: SharedSecretsSyncPayload,
    now_ms: i64,
) -> Result<usize> {
    if !security.is_trusted(sender_node_id) {
        anyhow::bail!("shared secrets from untrusted node {sender_node_id}");
    }
    if !repository::node_is_operator(&security.db, sender_node_id)? {
        anyhow::bail!(
            "shared secrets from {sender_node_id} ignored: the node is not an operator"
        );
    }
    let mut adopted = 0usize;
    for entry in payload.entries {
        if !repository::is_shared_secret_setting_key(&entry.key) {
            warn!(peer = %sender_node_id, key = %entry.key, "shared secrets: key is not a shared secret, skipped");
            continue;
        }
        if entry.hlc_wall_ms > now_ms + MAX_VERSION_LEAD_MS {
            warn!(peer = %sender_node_id, key = %entry.key, "shared secrets: version is ahead of the local clock, skipped");
            continue;
        }
        let hlc = HybridLogicalTimestamp {
            wall_time_ms: entry.hlc_wall_ms,
            logical: entry.hlc_logical,
            node_id: entry.hlc_node,
        };
        let opened = match security.open_from_peer(
            sender_node_id,
            &seal_context(&entry.key, &hlc),
            &entry.sealed,
        ) {
            Ok(opened) => opened,
            Err(e) => {
                warn!(peer = %sender_node_id, key = %entry.key, "shared secrets: {e}");
                continue;
            }
        };
        let Ok(value) = String::from_utf8(opened) else {
            warn!(peer = %sender_node_id, key = %entry.key, "shared secrets: value is not UTF-8, skipped");
            continue;
        };
        let secret = SharedSecretVersion {
            key: entry.key,
            value,
            hlc,
        };
        if repository::adopt_shared_secret_version(&security.db, security.settings_cipher(), &secret)? {
            adopted += 1;
        }
    }
    let keys = hash_keys(security);
    for entry in payload.bus_hash_keys {
        if entry.org_id.is_empty() || entry.org_id.len() > MAX_ORG_ID_BYTES {
            warn!(peer = %sender_node_id, "shared secrets: hash key names an invalid organization, skipped");
            continue;
        }
        // The stamp of a hash key is not a reason to refuse it: a rotation is
        // a higher version whatever the sender's clock says, and a stamp that
        // is far off only makes an equal-version key lose the tie
        // (`FieldHashKeys::adopt_at`). Refusing it would leave the receiver on
        // another key than the operator's for as long as the clock is wrong.
        let opened = match security.open_from_peer(
            sender_node_id,
            &hash_key_seal_context(&entry.org_id, entry.key_version, entry.rotated_at_ms),
            &entry.sealed,
        ) {
            Ok(opened) => Zeroizing::new(opened),
            Err(e) => {
                warn!(peer = %sender_node_id, org = %entry.org_id, "shared secrets: hash key: {e}");
                continue;
            }
        };
        let Ok(key_hex) = std::str::from_utf8(&opened).map(|text| Zeroizing::new(text.to_string()))
        else {
            warn!(peer = %sender_node_id, org = %entry.org_id, "shared secrets: hash key is not UTF-8, skipped");
            continue;
        };
        let incoming = FieldHashKeyVersion {
            org_id: entry.org_id,
            key_version: entry.key_version,
            created_at_ms: entry.created_at_ms,
            rotated_at_ms: entry.rotated_at_ms,
            key_hex,
        };
        match keys.adopt_at(&incoming, now_ms) {
            Ok(true) => adopted += 1,
            Ok(false) => {}
            Err(e) => warn!(peer = %sender_node_id, org = %incoming.org_id, "shared secrets: {e}"),
        }
    }
    for entry in payload.bus_bridge_secrets {
        match adopt_bridge_secret(security, sender_node_id, entry, now_ms) {
            Ok(true) => adopted += 1,
            Ok(false) => {}
            Err(e) => warn!(peer = %sender_node_id, "shared secrets: bridge secret: {e}"),
        }
    }
    Ok(adopted)
}

/// Adopts one bridge secret when this node hosts the bridge (the instance is
/// installed and the bridge row is here), the name is a known secret, the
/// version is not far ahead of the clock and it is newer than the held one.
fn adopt_bridge_secret(
    security: &MeshSecurity,
    sender_node_id: &str,
    entry: BusBridgeSecretEntry,
    now_ms: i64,
) -> Result<bool> {
    use crate::bus::bridge::{model, store::secret_context};
    if entry.instance_id.is_empty()
        || entry.org_id.is_empty()
        || entry.bridge_id.is_empty()
        || [&entry.instance_id, &entry.org_id, &entry.bridge_id]
            .iter()
            .any(|id| id.len() > MAX_ORG_ID_BYTES)
        || model::validate_secret_name(&entry.name).is_err()
        || entry.hlc_wall_ms > now_ms + MAX_VERSION_LEAD_MS
    {
        return Ok(false);
    }
    if !repository::bus_bridges::bus_instance_installed(&security.db, &entry.instance_id)? {
        return Ok(false);
    }
    let hlc = HybridLogicalTimestamp {
        wall_time_ms: entry.hlc_wall_ms,
        logical: entry.hlc_logical,
        node_id: entry.hlc_node,
    };
    let encrypted_value = if entry.cleared {
        None
    } else {
        let opened = Zeroizing::new(security.open_from_peer(
            sender_node_id,
            &bridge_secret_seal_context(
                &entry.instance_id,
                &entry.org_id,
                &entry.bridge_id,
                &entry.name,
                &hlc,
            ),
            &entry.sealed,
        )?);
        let value = std::str::from_utf8(&opened)
            .map_err(|_| anyhow::anyhow!("bridge secret is not UTF-8"))?;
        Some(security.settings_cipher().encrypt_bound(
            value,
            &secret_context(&entry.instance_id, &entry.org_id, &entry.bridge_id, &entry.name),
        )?)
    };
    // The clock follows the version that was adopted, so a later local write on
    // this node is stamped above it (the stamp is bounded by the lead check
    // above, so one frame cannot drag the clock far).
    let put = repository::bus_bridges::bus_bridge_secret_put(
        &security.db,
        &repository::bus_bridges::DbBusBridgeSecret {
            instance_id: entry.instance_id,
            org_id: entry.org_id,
            bridge_id: entry.bridge_id,
            name: entry.name,
            encrypted_value,
            hlc: hlc.clone(),
            updated_by: None,
        },
    )?;
    use repository::bus_bridges::SecretPut;
    Ok(match put {
        SecretPut::Written => {
            crate::sync::runtime::observe_core_hlc(&hlc);
            true
        }
        // Not here yet (the bridge row has not arrived) or not newer: nothing
        // adopted. The next anti-entropy round offers it again.
        SecretPut::Stale | SecretPut::NotFound => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::SyncNodeProfileUpdate;
    use std::sync::Arc;

    fn node() -> MeshSecurity {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db = Arc::new(crate::db::Db::from_connection(conn));
        MeshSecurity::new(db, Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))).unwrap()
    }

    fn trust(local: &MeshSecurity, peer: &MeshSecurity, operator: bool) {
        let peer_id = peer.ed25519_public_key_hex();
        local
            .add_trusted_key(&peer_id, &peer.public_key_hex(), "peer", None)
            .unwrap();
        repository::update_sync_node_profile(
            &local.db,
            &peer_id,
            &SyncNodeProfileUpdate {
                node_kind: None,
                operator: Some(operator),
            },
            None,
        )
        .unwrap();
    }

    fn stored(node: &MeshSecurity, key: &str) -> Option<String> {
        repository::get_setting_secure(&node.db, key, node.settings_cipher()).unwrap()
    }

    fn now_ms() -> i64 {
        crate::mesh::proto_conv::now_unix_ms()
    }

    #[test]
    fn a_secret_set_on_one_node_is_adopted_by_a_peer_that_sees_it_as_operator() {
        let (origin, receiver) = (node(), node());
        trust(&origin, &receiver, false);
        trust(&receiver, &origin, true);
        repository::set_shared_secret_setting_secure(
            &origin.db,
            "hf_token",
            "hf_value",
            origin.settings_cipher(),
        )
        .unwrap();

        let payload = build_for_peer(&origin, &receiver.ed25519_public_key_hex())
            .unwrap()
            .expect("payload");
        let adopted =
            ingest(&receiver, &origin.ed25519_public_key_hex(), payload.clone(), now_ms()).unwrap();

        assert_eq!(adopted, 1);
        assert_eq!(stored(&receiver, "hf_token").as_deref(), Some("hf_value"));
        // The same version a second time changes nothing, which ends the relay.
        let again = ingest(&receiver, &origin.ed25519_public_key_hex(), payload, now_ms()).unwrap();
        assert_eq!(again, 0);
    }

    #[test]
    fn a_node_that_is_not_an_operator_cannot_change_a_fleet_secret() {
        let (sender, receiver) = (node(), node());
        trust(&sender, &receiver, false);
        trust(&receiver, &sender, false);
        repository::set_shared_secret_setting_secure(
            &sender.db,
            "api_key_pepper",
            "attacker-pepper",
            sender.settings_cipher(),
        )
        .unwrap();
        let payload = build_for_peer(&sender, &receiver.ed25519_public_key_hex())
            .unwrap()
            .expect("payload");

        assert!(ingest(&receiver, &sender.ed25519_public_key_hex(), payload, now_ms()).is_err());
        assert_eq!(stored(&receiver, "api_key_pepper"), None);
    }

    #[test]
    fn an_older_version_does_not_replace_a_newer_local_secret() {
        let (stale, fresh) = (node(), node());
        trust(&stale, &fresh, true);
        trust(&fresh, &stale, true);
        repository::set_shared_secret_setting_secure(&stale.db, "hf_token", "old", stale.settings_cipher())
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        repository::set_shared_secret_setting_secure(&fresh.db, "hf_token", "new", fresh.settings_cipher())
            .unwrap();

        let payload = build_for_peer(&stale, &fresh.ed25519_public_key_hex())
            .unwrap()
            .expect("payload");
        let adopted = ingest(&fresh, &stale.ed25519_public_key_hex(), payload, now_ms()).unwrap();

        assert_eq!(adopted, 0);
        assert_eq!(stored(&fresh, "hf_token").as_deref(), Some("new"));
    }

    #[test]
    fn an_entry_sealed_for_another_node_or_moved_to_another_key_is_skipped() {
        let (origin, receiver, bystander) = (node(), node(), node());
        trust(&origin, &receiver, false);
        trust(&origin, &bystander, false);
        trust(&receiver, &origin, true);
        trust(&bystander, &origin, true);
        repository::set_shared_secret_setting_secure(
            &origin.db,
            "hf_token",
            "hf_value",
            origin.settings_cipher(),
        )
        .unwrap();
        let for_receiver = build_for_peer(&origin, &receiver.ed25519_public_key_hex())
            .unwrap()
            .expect("payload");

        let origin_id = origin.ed25519_public_key_hex();
        assert_eq!(ingest(&bystander, &origin_id, for_receiver.clone(), now_ms()).unwrap(), 0);

        let mut moved = for_receiver;
        moved.entries[0].key = "ngc_api_key".to_string();
        assert_eq!(ingest(&receiver, &origin_id, moved, now_ms()).unwrap(), 0);
        assert_eq!(stored(&receiver, "ngc_api_key"), None);
    }

    #[test]
    fn a_version_far_ahead_of_the_local_clock_is_skipped() {
        let (origin, receiver) = (node(), node());
        trust(&origin, &receiver, false);
        trust(&receiver, &origin, true);
        repository::set_shared_secret_setting_secure(
            &origin.db,
            "hf_token",
            "hf_value",
            origin.settings_cipher(),
        )
        .unwrap();
        let payload = build_for_peer(&origin, &receiver.ed25519_public_key_hex())
            .unwrap()
            .expect("payload");

        let long_ago = now_ms() - 10 * MAX_VERSION_LEAD_MS;
        let adopted = ingest(&receiver, &origin.ed25519_public_key_hex(), payload, long_ago).unwrap();

        assert_eq!(adopted, 0);
        assert_eq!(stored(&receiver, "hf_token"), None);
    }

    // ---- TentaBus F4 B7: per-organization hash keys -------------------------

    fn keys(node: &MeshSecurity) -> FieldHashKeys {
        hash_keys(node)
    }

    fn hash_of(node: &MeshSecurity, org: &str, value: &[u8]) -> String {
        keys(node).get_or_create(org).unwrap().hash_hex(value)
    }

    #[test]
    fn a_hash_key_made_on_one_node_gives_a_peer_the_same_hashes() {
        let (origin, receiver) = (node(), node());
        trust(&origin, &receiver, false);
        trust(&receiver, &origin, true);
        let before = hash_of(&origin, "org-1", b"Jan");

        let payload = build_for_peer(&origin, &receiver.ed25519_public_key_hex())
            .unwrap()
            .expect("payload");
        // The key never travels in the clear.
        let wire = crate::mesh::cbor::encode(&payload).unwrap();
        let key_hex = keys(&origin).export().unwrap()[0].key_hex.to_string();
        assert!(!String::from_utf8_lossy(&wire).contains(&key_hex));
        assert!(!wire.windows(32).any(|w| w == hex::decode(&key_hex).unwrap().as_slice()));

        let adopted =
            ingest(&receiver, &origin.ed25519_public_key_hex(), payload.clone(), now_ms()).unwrap();
        assert_eq!(adopted, 1);
        assert_eq!(hash_of(&receiver, "org-1", b"Jan"), before);
        // The same frame again changes nothing, which ends the relay.
        assert_eq!(
            ingest(&receiver, &origin.ed25519_public_key_hex(), payload, now_ms()).unwrap(),
            0
        );
    }

    #[test]
    fn two_nodes_that_each_made_a_key_converge_after_exchanging_them() {
        let (a, b) = (node(), node());
        trust(&a, &b, true);
        trust(&b, &a, true);
        hash_of(&a, "org-1", b"x");
        std::thread::sleep(std::time::Duration::from_millis(3));
        hash_of(&b, "org-1", b"x");
        assert_ne!(hash_of(&a, "org-1", b"Jan"), hash_of(&b, "org-1", b"Jan"));

        let from_a = build_for_peer(&a, &b.ed25519_public_key_hex()).unwrap().unwrap();
        let from_b = build_for_peer(&b, &a.ed25519_public_key_hex()).unwrap().unwrap();
        ingest(&b, &a.ed25519_public_key_hex(), from_a, now_ms()).unwrap();
        ingest(&a, &b.ed25519_public_key_hex(), from_b, now_ms()).unwrap();

        assert_eq!(hash_of(&a, "org-1", b"Jan"), hash_of(&b, "org-1", b"Jan"));
    }

    /// F4 B7 review R1 P2-1: a node that has just joined may hold a key it made
    /// itself before the organization's reached it. The organization's is the
    /// older one, and it wins on the joiner - and never the other way round, so
    /// the joiner cannot talk the fleet into a new key either.
    #[test]
    fn a_fresh_local_key_gives_way_to_the_older_key_of_the_fleet() {
        let (fleet, joiner) = (node(), node());
        trust(&fleet, &joiner, true);
        trust(&joiner, &fleet, true);
        hash_of(&fleet, "org-1", b"x");
        std::thread::sleep(std::time::Duration::from_millis(3));
        hash_of(&joiner, "org-1", b"x");
        let fleet_hash = hash_of(&fleet, "org-1", b"Jan");
        assert_ne!(hash_of(&joiner, "org-1", b"Jan"), fleet_hash);

        let from_joiner = build_for_peer(&joiner, &fleet.ed25519_public_key_hex())
            .unwrap()
            .unwrap();
        assert_eq!(
            ingest(&fleet, &joiner.ed25519_public_key_hex(), from_joiner, now_ms()).unwrap(),
            0,
            "the newer key does not replace the fleet's"
        );
        assert_eq!(hash_of(&fleet, "org-1", b"Jan"), fleet_hash);

        let from_fleet = build_for_peer(&fleet, &joiner.ed25519_public_key_hex())
            .unwrap()
            .unwrap();
        assert_eq!(
            ingest(&joiner, &fleet.ed25519_public_key_hex(), from_fleet, now_ms()).unwrap(),
            1
        );
        assert_eq!(hash_of(&joiner, "org-1", b"Jan"), fleet_hash);
        assert_eq!(
            keys(&joiner).info("org-1").unwrap().unwrap().key_version,
            1,
            "the version did not move"
        );
    }

    /// F4 B7 review R1 P3-1: a rotation raises the version and an independent
    /// older v1 cannot take it back; a version no `u32` holds is refused.
    #[test]
    fn a_rotated_key_is_not_replaced_by_an_unrelated_older_version_and_a_huge_version_is_refused() {
        let (a, b) = (node(), node());
        trust(&a, &b, true);
        trust(&b, &a, true);
        hash_of(&a, "org-1", b"x");
        keys(&a).rotate("org-1", 1).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        hash_of(&b, "org-1", b"x");
        let rotated = hash_of(&a, "org-1", b"Jan");

        let from_a = build_for_peer(&a, &b.ed25519_public_key_hex()).unwrap().unwrap();
        ingest(&b, &a.ed25519_public_key_hex(), from_a, now_ms()).unwrap();
        assert_eq!(hash_of(&b, "org-1", b"Jan"), rotated);
        let from_b = build_for_peer(&b, &a.ed25519_public_key_hex()).unwrap().unwrap();
        assert_eq!(ingest(&a, &b.ed25519_public_key_hex(), from_b, now_ms()).unwrap(), 0);
        assert_eq!(keys(&a).info("org-1").unwrap().unwrap().key_version, 2);

        // A frame naming a version beyond u32::MAX is skipped, whatever sealed it.
        let sealed_for_b = |version: i64| {
            let key = keys(&a).export().unwrap().remove(0);
            let sealed = a
                .seal_for_peer(
                    &b.ed25519_public_key_hex(),
                    &hash_key_seal_context("org-9", version, key.rotated_at_ms),
                    key.key_hex.as_bytes(),
                )
                .unwrap();
            SharedSecretsSyncPayload {
                entries: vec![],
                bus_bridge_secrets: Vec::new(),
                bus_hash_keys: vec![BusHashKeyEntry {
                    org_id: "org-9".to_string(),
                    key_version: version,
                    created_at_ms: key.created_at_ms,
                    rotated_at_ms: key.rotated_at_ms,
                    sealed,
                }],
            }
        };
        assert_eq!(
            ingest(&b, &a.ed25519_public_key_hex(), sealed_for_b(i64::MAX), now_ms()).unwrap(),
            0
        );
        assert!(keys(&b).info("org-9").unwrap().is_none());
        assert_eq!(
            ingest(&b, &a.ed25519_public_key_hex(), sealed_for_b(3), now_ms()).unwrap(),
            1
        );
    }

    /// F4 B7 review R1 P3-5: a table of hash keys that cannot be listed does
    /// not take the fleet's other secrets down with it.
    #[test]
    fn a_broken_hash_key_table_does_not_stop_the_other_secrets_from_going_out() {
        let origin = node();
        let peer = node();
        trust(&origin, &peer, false);
        repository::set_shared_secret_setting_secure(
            &origin.db,
            "hf_token",
            "hf_value",
            origin.settings_cipher(),
        )
        .unwrap();
        origin
            .db
            .write()
            .unwrap()
            .execute("DROP TABLE bus_field_hash_keys", [])
            .unwrap();
        let payload = build_for_peer(&origin, &peer.ed25519_public_key_hex())
            .unwrap()
            .expect("the secrets still go out");
        assert_eq!(payload.entries.len(), 1);
        assert!(payload.bus_hash_keys.is_empty());
    }

    #[test]
    fn a_rotation_reaches_the_peers_and_old_hashes_stop_matching_everywhere() {
        let (a, b) = (node(), node());
        trust(&a, &b, true);
        trust(&b, &a, true);
        let old = hash_of(&a, "org-1", b"Jan");
        let first = build_for_peer(&a, &b.ed25519_public_key_hex()).unwrap().unwrap();
        ingest(&b, &a.ed25519_public_key_hex(), first, now_ms()).unwrap();
        assert_eq!(hash_of(&b, "org-1", b"Jan"), old);

        keys(&a).rotate("org-1", 1).unwrap();
        let rotated = build_for_peer(&a, &b.ed25519_public_key_hex()).unwrap().unwrap();
        assert_eq!(
            ingest(&b, &a.ed25519_public_key_hex(), rotated, now_ms()).unwrap(),
            1
        );
        let new = hash_of(&b, "org-1", b"Jan");
        assert_ne!(new, old);
        assert_eq!(new, hash_of(&a, "org-1", b"Jan"));
    }

    #[test]
    fn a_node_that_is_not_an_operator_cannot_change_a_hash_key() {
        let (sender, receiver) = (node(), node());
        trust(&sender, &receiver, false);
        trust(&receiver, &sender, false);
        hash_of(&sender, "org-1", b"x");
        let payload = build_for_peer(&sender, &receiver.ed25519_public_key_hex())
            .unwrap()
            .unwrap();
        assert!(ingest(&receiver, &sender.ed25519_public_key_hex(), payload, now_ms()).is_err());
        assert!(keys(&receiver).info("org-1").unwrap().is_none());
    }

    #[test]
    fn a_hash_key_sealed_for_another_node_or_moved_to_another_organization_is_skipped() {
        let (origin, receiver, bystander) = (node(), node(), node());
        trust(&origin, &receiver, false);
        trust(&origin, &bystander, false);
        trust(&receiver, &origin, true);
        trust(&bystander, &origin, true);
        hash_of(&origin, "org-1", b"x");
        let for_receiver = build_for_peer(&origin, &receiver.ed25519_public_key_hex())
            .unwrap()
            .unwrap();
        let origin_id = origin.ed25519_public_key_hex();

        assert_eq!(ingest(&bystander, &origin_id, for_receiver.clone(), now_ms()).unwrap(), 0);
        assert!(keys(&bystander).info("org-1").unwrap().is_none());

        let mut moved = for_receiver.clone();
        moved.bus_hash_keys[0].org_id = "org-2".to_string();
        assert_eq!(ingest(&receiver, &origin_id, moved, now_ms()).unwrap(), 0);
        let mut renumbered = for_receiver;
        renumbered.bus_hash_keys[0].key_version = 9;
        assert_eq!(ingest(&receiver, &origin_id, renumbered, now_ms()).unwrap(), 0);
        assert!(keys(&receiver).info("org-1").unwrap().is_none());
        assert!(keys(&receiver).info("org-2").unwrap().is_none());
    }

    /// F4 B7 review R2 P3-7: the clock window is not a reason to refuse a hash
    /// key (a skewed operator clock must not keep its rotations away); only an
    /// organization-less entry is skipped.
    #[test]
    fn a_hash_key_far_ahead_of_the_local_clock_is_still_adopted_and_one_for_no_organization_is_skipped() {
        let (origin, receiver) = (node(), node());
        trust(&origin, &receiver, false);
        trust(&receiver, &origin, true);
        hash_of(&origin, "org-1", b"x");
        let payload = build_for_peer(&origin, &receiver.ed25519_public_key_hex())
            .unwrap()
            .unwrap();
        let mut nameless = payload.clone();
        nameless.bus_hash_keys[0].org_id = String::new();
        assert_eq!(
            ingest(&receiver, &origin.ed25519_public_key_hex(), nameless, now_ms()).unwrap(),
            0
        );
        assert!(keys(&receiver).info("org-1").unwrap().is_none());
        // The receiver's clock is far behind the stamp of the key.
        let long_ago = now_ms() - 10 * MAX_VERSION_LEAD_MS;
        assert_eq!(
            ingest(&receiver, &origin.ed25519_public_key_hex(), payload, long_ago).unwrap(),
            1
        );
        assert_eq!(
            hash_of(&receiver, "org-1", b"Jan"),
            hash_of(&origin, "org-1", b"Jan")
        );
    }

    #[test]
    fn a_frame_from_a_peer_that_predates_hash_keys_still_decodes() {
        #[derive(serde::Serialize)]
        struct Legacy {
            entries: Vec<SharedSecretEntry>,
        }
        let bytes = crate::mesh::cbor::encode(&Legacy { entries: vec![] }).unwrap();
        let decoded: SharedSecretsSyncPayload = crate::mesh::cbor::decode(&bytes).unwrap();
        assert!(decoded.entries.is_empty() && decoded.bus_hash_keys.is_empty());
        assert!(decoded.bus_bridge_secrets.is_empty());
    }

    // ---- bridge secrets (M5) -------------------------------------------------

    use crate::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret};
    use crate::bus::bridge::store::{self, Actor};
    use crate::db::repository::bus_bridges::{self as bridges, DbBusBridge};

    const INSTANCE: &str = "tentabus-00000001";
    const ORG: &str = "org-default";
    const SECRET: &str = "hunter2-very-secret-value";

    /// A bridge with its password on `origin`.
    fn bridge_with_secret(origin: &MeshSecurity) -> DbBusBridge {
        let config = BridgeConfig {
            name: "plant-mqtt".to_string(),
            kind: BridgeKind::Mqtt,
            environment: "dev".to_string(),
            endpoint: serde_json::json!({"hosts": ["b"]}).as_object().unwrap().clone(),
            tls: Default::default(),
            auth: Default::default(),
            limits: None,
            routes: Vec::new(),
        };
        let created =
            store::create_bridge(&origin.db, INSTANCE, ORG, &config, Actor::default()).unwrap();
        store::secret_set(
            &origin.db,
            origin.settings_cipher(),
            INSTANCE,
            ORG,
            &created.bridge_id,
            "password",
            BridgeSecret::new(SECRET.to_string()),
            Actor::default(),
        )
        .unwrap();
        bridges::bus_bridge_get(&origin.db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap()
    }

    /// Makes `host` a node that hosts the instance and holds the bridge row
    /// (what the ledger does on a hosting node).
    fn host_bridge(host: &MeshSecurity, row: &DbBusBridge) {
        let conn = host.db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO addons (addon_id, package_id, name, version, display_name) \
             VALUES (?1, 'tentabus', ?1, '0.0.0', ?1)",
            [INSTANCE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, \
             environment, endpoint_json, tls_json, auth_json, limits_json, routes_json, key_uid, \
             created_by, created_at_ms, updated_at_ms, generation) \
             VALUES (?1,?2,?3,?4,?5,0,?6,?7,?8,?9,NULL,?10,?11,NULL,1,1,1)",
            rusqlite::params![
                row.instance_id, row.org_id, row.bridge_id, row.name, row.kind, row.environment,
                row.endpoint_json, row.tls_json, row.auth_json, row.routes_json, row.key_uid
            ],
        )
        .unwrap();
    }

    /// The instance's single partition: led by `leader`, replicated on `replicas`.
    fn assign(origin: &MeshSecurity, leader: &str, replicas: &[&str]) {
        let conn = origin.db.write().unwrap();
        conn.execute("DELETE FROM bus_partition_assignments", []).unwrap();
        conn.execute(
            "INSERT INTO bus_partition_assignments (instance_id, org_id, topic, partition, \
             leader_node_id, replicas, isr, leader_epoch, environment, updated_at_ms) \
             VALUES (?1, ?2, 'orders', 0, ?3, ?4, ?4, 1, 'prod', 1)",
            rusqlite::params![
                INSTANCE,
                ORG,
                leader,
                serde_json::to_string(replicas).unwrap()
            ],
        )
        .unwrap();
    }

    fn bridge_entries(payload: Option<SharedSecretsSyncPayload>) -> Vec<BusBridgeSecretEntry> {
        payload.map(|p| p.bus_bridge_secrets).unwrap_or_default()
    }

    fn held(node: &MeshSecurity, row: &DbBusBridge) -> Option<String> {
        store::secret_get(
            &node.db,
            node.settings_cipher(),
            INSTANCE,
            ORG,
            &row.bridge_id,
            "password",
        )
        .unwrap()
        .map(|s| s.expose().to_string())
    }

    #[test]
    fn a_peer_that_holds_a_partition_of_the_instance_gets_the_bridge_secret() {
        let (origin, host, bystander) = (node(), node(), node());
        for (a, b) in [(&origin, &host), (&origin, &bystander)] {
            trust(a, b, false);
            trust(b, a, true);
        }
        let row = bridge_with_secret(&origin);
        host_bridge(&host, &row);
        host_bridge(&bystander, &row);
        let (host_id, other_id) = (host.ed25519_public_key_hex(), bystander.ed25519_public_key_hex());
        assign(&origin, "origin", &["origin", &host_id]);

        let payload = build_for_peer(&origin, &host_id).unwrap();
        let entries = bridge_entries(payload.clone());
        assert_eq!(entries.len(), 1);
        assert!(!format!("{entries:?}").contains(SECRET));
        let adopted = ingest(&host, &origin.ed25519_public_key_hex(), payload.unwrap(), now_ms()).unwrap();
        assert_eq!(adopted, 1);
        assert_eq!(held(&host, &row).as_deref(), Some(SECRET));

        // A node that holds no partition of the instance is sent nothing.
        assert!(bridge_entries(build_for_peer(&origin, &other_id).unwrap()).is_empty());
        assert_eq!(held(&bystander, &row), None);
    }

    /// A node that gains a partition (a new replica, a transfer of leadership)
    /// is sent the secret on the next round, with nothing done by hand; one
    /// that loses all of them is sent nothing new and keeps what it holds.
    #[test]
    fn a_node_that_gains_a_partition_receives_the_secret_on_the_next_round() {
        let (origin, joiner) = (node(), node());
        trust(&origin, &joiner, false);
        trust(&joiner, &origin, true);
        let row = bridge_with_secret(&origin);
        host_bridge(&joiner, &row);
        let joiner_id = joiner.ed25519_public_key_hex();
        let origin_id = origin.ed25519_public_key_hex();

        assign(&origin, &origin_id, &[&origin_id]);
        assert!(bridge_entries(build_for_peer(&origin, &joiner_id).unwrap()).is_empty());
        assert_eq!(held(&joiner, &row), None);

        assign(&origin, &origin_id, &[&origin_id, &joiner_id]);
        let payload = build_for_peer(&origin, &joiner_id).unwrap().expect("payload");
        assert_eq!(ingest(&joiner, &origin_id, payload, now_ms()).unwrap(), 1);
        assert_eq!(held(&joiner, &row).as_deref(), Some(SECRET));

        // Leadership moves to the joiner: it is still a member.
        assign(&origin, &joiner_id, &[&origin_id]);
        assert_eq!(bridge_entries(build_for_peer(&origin, &joiner_id).unwrap()).len(), 1);

        // It loses every partition: nothing new is sent, nothing is wiped.
        assign(&origin, &origin_id, &[&origin_id]);
        assert!(bridge_entries(build_for_peer(&origin, &joiner_id).unwrap()).is_empty());
        assert_eq!(held(&joiner, &row).as_deref(), Some(SECRET));
    }

    #[test]
    fn a_bridge_secret_sealed_for_another_node_or_moved_is_skipped() {
        let (origin, host, other) = (node(), node(), node());
        for b in [&host, &other] {
            trust(&origin, b, false);
            trust(b, &origin, true);
        }
        let row = bridge_with_secret(&origin);
        host_bridge(&host, &row);
        host_bridge(&other, &row);
        let (host_id, origin_id) = (host.ed25519_public_key_hex(), origin.ed25519_public_key_hex());
        assign(&origin, &origin_id, &[&origin_id, &host_id]);
        let payload = build_for_peer(&origin, &host_id).unwrap().expect("payload");

        // Sealed for `host`, replayed to `other`.
        assert_eq!(ingest(&other, &origin_id, payload.clone(), now_ms()).unwrap(), 0);
        assert_eq!(held(&other, &row), None);

        // Planted under another name or bridge: the seal context no longer fits.
        let mut renamed = payload.clone();
        renamed.bus_bridge_secrets[0].name = "sasl_password".to_string();
        assert_eq!(ingest(&host, &origin_id, renamed, now_ms()).unwrap(), 0);
        let mut moved = payload.clone();
        moved.bus_bridge_secrets[0].bridge_id = "22222222-2222-4222-8222-222222222222".to_string();
        assert_eq!(ingest(&host, &origin_id, moved, now_ms()).unwrap(), 0);
        let mut unknown_name = payload.clone();
        unknown_name.bus_bridge_secrets[0].name = "passwrod".to_string();
        assert_eq!(ingest(&host, &origin_id, unknown_name, now_ms()).unwrap(), 0);
        let mut far_ahead = payload.clone();
        far_ahead.bus_bridge_secrets[0].hlc_wall_ms = now_ms() + 10 * MAX_VERSION_LEAD_MS;
        assert_eq!(ingest(&host, &origin_id, far_ahead, now_ms()).unwrap(), 0);
        assert_eq!(held(&host, &row), None);
        assert_eq!(ingest(&host, &origin_id, payload, now_ms()).unwrap(), 1);
    }

    #[test]
    fn a_bridge_secret_for_an_instance_or_bridge_not_hosted_here_is_skipped() {
        let (origin, node_without_bridge, node_without_instance) = (node(), node(), node());
        for b in [&node_without_bridge, &node_without_instance] {
            trust(&origin, b, false);
            trust(b, &origin, true);
        }
        let row = bridge_with_secret(&origin);
        let origin_id = origin.ed25519_public_key_hex();
        let ids = [
            node_without_bridge.ed25519_public_key_hex(),
            node_without_instance.ed25519_public_key_hex(),
        ];
        assign(&origin, &origin_id, &[&origin_id, &ids[0], &ids[1]]);
        // The instance is installed, the bridge row has not arrived.
        node_without_bridge
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, package_id, name, version, display_name) \
                 VALUES (?1, 'tentabus', ?1, '0.0.0', ?1)",
                [INSTANCE],
            )
            .unwrap();
        for (target, id) in [(&node_without_bridge, &ids[0]), (&node_without_instance, &ids[1])] {
            let payload = build_for_peer(&origin, id).unwrap().expect("payload");
            assert_eq!(ingest(target, &origin_id, payload, now_ms()).unwrap(), 0);
            assert!(bridges::bus_bridge_secret_list_all(&target.db).unwrap().is_empty());
        }
        let _ = row;
    }

    #[test]
    fn a_bridge_secret_from_a_node_that_is_not_an_operator_is_refused() {
        let (origin, host) = (node(), node());
        trust(&origin, &host, false);
        trust(&host, &origin, false);
        let row = bridge_with_secret(&origin);
        host_bridge(&host, &row);
        let host_id = host.ed25519_public_key_hex();
        assign(&origin, "origin", &[&host_id]);
        let payload = build_for_peer(&origin, &host_id).unwrap().expect("payload");
        assert!(ingest(&host, &origin.ed25519_public_key_hex(), payload, now_ms()).is_err());
        assert_eq!(held(&host, &row), None);
    }

    #[test]
    fn an_older_bridge_secret_never_replaces_a_newer_one_and_a_clear_is_not_undone() {
        let (origin, host) = (node(), node());
        trust(&origin, &host, false);
        trust(&host, &origin, true);
        let row = bridge_with_secret(&origin);
        host_bridge(&host, &row);
        let (host_id, origin_id) = (host.ed25519_public_key_hex(), origin.ed25519_public_key_hex());
        assign(&origin, &origin_id, &[&host_id]);
        let first = build_for_peer(&origin, &host_id).unwrap().expect("payload");
        assert_eq!(ingest(&host, &origin_id, first.clone(), now_ms()).unwrap(), 1);
        // Same version again: nothing to adopt.
        assert_eq!(ingest(&host, &origin_id, first.clone(), now_ms()).unwrap(), 0);

        std::thread::sleep(std::time::Duration::from_millis(5));
        store::secret_clear(&origin.db, INSTANCE, ORG, &row.bridge_id, "password", Actor::default())
            .unwrap();
        let cleared = build_for_peer(&origin, &host_id).unwrap().expect("payload");
        assert!(cleared.bus_bridge_secrets[0].cleared && cleared.bus_bridge_secrets[0].sealed.is_empty());
        assert_eq!(ingest(&host, &origin_id, cleared, now_ms()).unwrap(), 1);
        assert_eq!(held(&host, &row), None);
        // The old set arrives late: the tombstone wins.
        assert_eq!(ingest(&host, &origin_id, first, now_ms()).unwrap(), 0);
        assert_eq!(held(&host, &row), None);
    }

    #[test]
    fn a_hash_key_failure_or_missing_bridges_do_not_stop_the_other_secrets() {
        let origin = node();
        // No bridge anywhere: nothing bridge-related, and no empty frame.
        assert!(bridge_entries(build_for_peer(&origin, "peer").unwrap()).is_empty());
        assert!(build_for_peer(&origin, "peer").unwrap().is_none());
    }

    /// A frame that reaches a node before the bridge row is not adopted, and not
    /// lost: the periodic offer (`build_bridge_secrets_for_peer`, sent by the
    /// sync scheduler's anti-entropy round) delivers it once the row is there.
    #[test]
    fn a_secret_that_arrives_before_its_bridge_row_is_delivered_by_the_next_offer() {
        let (origin, host) = (node(), node());
        trust(&origin, &host, false);
        trust(&host, &origin, true);
        let row = bridge_with_secret(&origin);
        let (host_id, origin_id) = (host.ed25519_public_key_hex(), origin.ed25519_public_key_hex());
        assign(&origin, &origin_id, &[&origin_id, &host_id]);
        // The instance is installed on the host, the bridge row is not here yet.
        host.db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, package_id, name, version, display_name) \
                 VALUES (?1, 'tentabus', ?1, '0.0.0', ?1)",
                [INSTANCE],
            )
            .unwrap();
        let first = build_bridge_secrets_for_peer(&origin, &host_id).unwrap().expect("offer");
        assert!(first.entries.is_empty() && first.bus_hash_keys.is_empty());
        assert_eq!(ingest(&host, &origin_id, first, now_ms()).unwrap(), 0);
        assert_eq!(held(&host, &row), None);

        host_bridge(&host, &row);
        let second = build_bridge_secrets_for_peer(&origin, &host_id).unwrap().expect("offer");
        assert_eq!(ingest(&host, &origin_id, second, now_ms()).unwrap(), 1);
        assert_eq!(held(&host, &row).as_deref(), Some(SECRET));
        // Converged: the offer is idempotent.
        let third = build_bridge_secrets_for_peer(&origin, &host_id).unwrap().expect("offer");
        assert_eq!(ingest(&host, &origin_id, third, now_ms()).unwrap(), 0);
        // A peer that holds no partition is offered nothing.
        assign(&origin, &origin_id, &[&origin_id]);
        assert!(build_bridge_secrets_for_peer(&origin, &host_id).unwrap().is_none());
    }

    /// Another organization's partitions say nothing about this bridge's host set.
    #[test]
    fn a_partition_of_another_organization_does_not_make_a_node_a_host() {
        let (origin, other) = (node(), node());
        trust(&origin, &other, false);
        trust(&other, &origin, true);
        let _row = bridge_with_secret(&origin);
        let other_id = other.ed25519_public_key_hex();
        assign(&origin, &origin.ed25519_public_key_hex(), &[]);
        origin
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO bus_partition_assignments (instance_id, org_id, topic, partition, \
                 leader_node_id, replicas, isr, leader_epoch, environment, updated_at_ms) \
                 VALUES (?1, 'another-org', 'orders', 0, ?2, '[]', '[]', 1, 'prod', 1)",
                rusqlite::params![INSTANCE, other_id],
            )
            .unwrap();
        assert!(bridge_entries(build_for_peer(&origin, &other_id).unwrap()).is_empty());
        assert!(!repository::bus_bridges::bus_instance_nodes(&origin.db, INSTANCE, ORG)
            .unwrap()
            .contains(&other_id));
        assert!(repository::bus_bridges::bus_instance_nodes(&origin.db, INSTANCE, "another-org")
            .unwrap()
            .contains(&other_id));
    }

    /// An adopted version stamped ahead of this node's clock (within the lead
    /// window) must not make the operator's own later write lose: a local write is
    /// stamped above whatever is held, and a re-delivery of the old version does
    /// not undo it.
    #[test]
    fn a_local_secret_write_beats_an_adopted_version_stamped_ahead_of_the_clock() {
        let (origin, host) = (node(), node());
        trust(&origin, &host, false);
        trust(&host, &origin, true);
        let row = bridge_with_secret(&origin);
        host_bridge(&host, &row);
        let (host_id, origin_id) = (host.ed25519_public_key_hex(), origin.ed25519_public_key_hex());
        assign(&origin, &origin_id, &[&host_id]);
        // The origin's clock runs a minute ahead.
        origin
            .db
            .write()
            .unwrap()
            .execute(
                "UPDATE bus_bridge_secrets SET hlc_wall_ms = ?1 WHERE bridge_id = ?2",
                rusqlite::params![now_ms() + 60_000, row.bridge_id],
            )
            .unwrap();
        let ahead = build_for_peer(&origin, &host_id).unwrap().expect("payload");
        assert_eq!(ingest(&host, &origin_id, ahead.clone(), now_ms()).unwrap(), 1);
        assert_eq!(held(&host, &row).as_deref(), Some(SECRET));

        store::secret_set(
            &host.db,
            host.settings_cipher(),
            INSTANCE,
            ORG,
            &row.bridge_id,
            "password",
            BridgeSecret::new("rotated-by-the-operator".to_string()),
            Actor::default(),
        )
        .unwrap();
        assert_eq!(held(&host, &row).as_deref(), Some("rotated-by-the-operator"));
        // The old, ahead-stamped version arrives again: it does not win back.
        assert_eq!(ingest(&host, &origin_id, ahead, now_ms()).unwrap(), 0);
        assert_eq!(held(&host, &row).as_deref(), Some("rotated-by-the-operator"));
    }
}
