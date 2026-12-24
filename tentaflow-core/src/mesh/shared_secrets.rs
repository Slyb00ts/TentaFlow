// =============================================================================
// File: mesh/shared_secrets.rs
// Purpose: Replication of fleet-wide secret settings (`hf_token`, `ngc_api_key`,
//          `api_key_pepper`) between trusted nodes, and of the per-organization
//          keys of hashed bus fields (`bus::field_hash_key`, TentaBus F4 B7).
//          S3 access key secrets and S3 instance keys (KEK, STS, listing
//          tokens) go only to nodes that host their instance.
//          Each secret travels sealed for the one peer that receives it and
//          never enters the sync ledger, whose operation bodies are stored and
//          relayed in plaintext.
// =============================================================================

use anyhow::Result;
use tentaflow_protocol::mesh::{
    BusBridgeSecretEntry, BusHashKeyEntry, ExternalServiceSecretEntry, S3InstanceKeyEntry,
    S3KeySecretEntry, SharedSecretEntry, SharedSecretsSyncPayload,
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
            place: row.place,
            hlc_wall_ms: row.hlc.wall_time_ms,
            hlc_logical: row.hlc.logical,
            hlc_node: row.hlc.node_id,
            cleared: row.encrypted_value.is_none(),
            sealed,
        });
    }
    Ok(out)
}

/// Binds a sealed secret of an external service to the service, the name, the
/// place it is sent to and the version.
fn external_service_seal_context(
    service_id: &str,
    name: &str,
    place: &str,
    hlc: &HybridLogicalTimestamp,
) -> Vec<u8> {
    format!(
        "external-service-secret-seal|{service_id}|{name}|{place}|{}|{}|{}",
        hlc.wall_time_ms, hlc.logical, hlc.node_id
    )
    .into_bytes()
}

/// The login data of external services. Every peer gets them: a flow may run on
/// any node of the mesh.
fn external_service_secret_entries(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Vec<ExternalServiceSecretEntry>> {
    use crate::external_services::secret_context;
    let mut out = Vec::new();
    for row in repository::external_services::secrets_all(&security.db)? {
        let sealed = match &row.encrypted_value {
            None => Vec::new(),
            Some(encrypted) => {
                let context = secret_context(&row.service_id, &row.name, &row.place);
                let opened = match security.settings_cipher().decrypt_bound(encrypted, &context) {
                    Ok(opened) if opened.bound => Zeroizing::new(opened.value),
                    _ => {
                        warn!(service = %row.service_id, "shared secrets: secret of an external service cannot be opened, not sent");
                        continue;
                    }
                };
                security.seal_for_peer(
                    peer_node_id,
                    &external_service_seal_context(
                        &row.service_id,
                        &row.name,
                        &row.place,
                        &row.hlc,
                    ),
                    opened.as_bytes(),
                )?
            }
        };
        out.push(ExternalServiceSecretEntry {
            service_id: row.service_id,
            name: row.name,
            place: row.place,
            hlc_wall_ms: row.hlc.wall_time_ms,
            hlc_logical: row.hlc.logical,
            hlc_node: row.hlc.node_id,
            cleared: row.encrypted_value.is_none(),
            sealed,
        });
    }
    Ok(out)
}

/// Adopts the secret of a service this node knows, when it is newer than the
/// held one and its version is not far ahead of the clock.
fn adopt_external_service_secret(
    security: &MeshSecurity,
    sender_node_id: &str,
    entry: ExternalServiceSecretEntry,
    now_ms: i64,
) -> Result<bool> {
    use crate::external_services::secret_context;
    if [&entry.service_id, &entry.name]
        .iter()
        .any(|id| id.is_empty() || id.len() > MAX_ORG_ID_BYTES)
        || entry.hlc_wall_ms > now_ms + MAX_VERSION_LEAD_MS
    {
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
            &external_service_seal_context(&entry.service_id, &entry.name, &entry.place, &hlc),
            &entry.sealed,
        )?);
        let value = std::str::from_utf8(&opened)
            .map_err(|_| anyhow::anyhow!("secret of an external service is not UTF-8"))?;
        let context = secret_context(&entry.service_id, &entry.name, &entry.place);
        Some(security.settings_cipher().encrypt_bound(value, &context)?)
    };
    let adopted = repository::external_services::adopt_secret(
        &security.db,
        &repository::external_services::DbExternalServiceSecret {
            service_id: entry.service_id,
            name: entry.name,
            place: entry.place,
            encrypted_value,
            hlc: hlc.clone(),
            updated_by: None,
        },
    )?;
    if adopted {
        // A later local write is stamped above the adopted version.
        crate::sync::runtime::observe_core_hlc(&hlc);
    }
    Ok(adopted)
}

/// Binds a sealed S3 key secret to its instance, organization and key.
fn s3_key_secret_seal_context(instance_id: &str, org_id: &str, access_key_id: &str) -> Vec<u8> {
    format!("s3-key-secret-seal|{instance_id}|{org_id}|{access_key_id}").into_bytes()
}

/// The S3 key secrets `peer_node_id` may hold: those of instances the peer
/// hosts (it has per-node settings for them, plan LH01 section 7.1). Read at
/// send time, so a node that starts hosting an instance gets the secrets on
/// the next round.
fn s3_key_secret_entries(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Vec<S3KeySecretEntry>> {
    use repository::s3;
    let mut hosts: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for row in s3::s3_secret_list_all(&security.db)? {
        let hosted = match hosts.get(&row.instance_id) {
            Some(hosted) => *hosted,
            None => {
                let hosted =
                    s3::s3_instance_nodes(&security.db, &row.instance_id)?.contains(peer_node_id);
                hosts.insert(row.instance_id.clone(), hosted);
                hosted
            }
        };
        if !hosted {
            continue;
        }
        let opened = match security.settings_cipher().decrypt_bound(
            &row.encrypted_secret,
            &s3::secret_context(&row.instance_id, &row.org_id, &row.access_key_id),
        ) {
            Ok(opened) if opened.bound => Zeroizing::new(opened.value),
            _ => {
                warn!(key = %row.access_key_id, "shared secrets: s3 key secret cannot be opened, not sent");
                continue;
            }
        };
        let sealed = security.seal_for_peer(
            peer_node_id,
            &s3_key_secret_seal_context(&row.instance_id, &row.org_id, &row.access_key_id),
            opened.as_bytes(),
        )?;
        out.push(S3KeySecretEntry {
            instance_id: row.instance_id,
            org_id: row.org_id,
            access_key_id: row.access_key_id,
            set_at_ms: row.set_at_ms,
            sealed,
        });
    }
    Ok(out)
}

/// Stores one S3 key secret when this node holds the key row and no secret.
fn adopt_s3_key_secret(
    security: &MeshSecurity,
    sender_node_id: &str,
    entry: S3KeySecretEntry,
) -> Result<bool> {
    use repository::s3;
    if [&entry.instance_id, &entry.org_id, &entry.access_key_id]
        .iter()
        .any(|id| id.is_empty() || id.len() > MAX_ORG_ID_BYTES)
    {
        return Ok(false);
    }
    if s3::s3_secret_get(&security.db, &entry.access_key_id)?.is_some()
        || !s3::s3_instance_installed(&security.db, &entry.instance_id)?
    {
        return Ok(false);
    }
    // Only a node hosting the instance keeps its key secrets. A secret that
    // arrives before this node's settings replicated is offered again on the
    // next round.
    let local = crate::sync::runtime::local_node_id().unwrap_or_else(|| "local".to_string());
    if !s3::s3_instance_nodes(&security.db, &entry.instance_id)?.contains(&local) {
        return Ok(false);
    }
    let opened = Zeroizing::new(security.open_from_peer(
        sender_node_id,
        &s3_key_secret_seal_context(&entry.instance_id, &entry.org_id, &entry.access_key_id),
        &entry.sealed,
    )?);
    let value =
        std::str::from_utf8(&opened).map_err(|_| anyhow::anyhow!("s3 key secret is not UTF-8"))?;
    let encrypted_secret = security.settings_cipher().encrypt_bound(
        value,
        &s3::secret_context(&entry.instance_id, &entry.org_id, &entry.access_key_id),
    )?;
    s3::s3_secret_adopt(
        &security.db,
        &s3::DbS3KeySecret {
            access_key_id: entry.access_key_id,
            instance_id: entry.instance_id,
            org_id: entry.org_id,
            encrypted_secret,
            set_at_ms: entry.set_at_ms,
        },
    )
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::cell::RefCell;

    thread_local! {
        static BEFORE_REPLACE: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs `f` once, between reading a held S3 instance key that does not
    /// open and replacing it with a peer's copy.
    pub(crate) fn on_before_replace(f: impl FnOnce() + 'static) {
        BEFORE_REPLACE.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    }

    pub(super) fn before_replace() {
        if let Some(f) = BEFORE_REPLACE.with(|h| h.borrow_mut().take()) {
            f();
        }
    }
}

/// Binds a sealed S3 instance key to its instance, kind and id.
fn s3_instance_key_seal_context(instance_id: &str, kind: &str, key_id: &str) -> Vec<u8> {
    format!("s3-instance-key-seal|{instance_id}|{kind}|{key_id}").into_bytes()
}

/// The S3 instance keys (KEKs, STS key, listing token key) `peer_node_id` may
/// hold: those of instances the peer hosts, like the key secrets.
fn s3_instance_key_entries(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Vec<S3InstanceKeyEntry>> {
    use repository::s3;
    let mut hosts: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for row in s3::s3_instance_key_list(&security.db, None)? {
        // The keys of a removed instance go to nobody, also to a node that
        // announces itself as its host (audit S3-6-3 N28).
        let hosted = match hosts.get(&row.instance_id) {
            Some(hosted) => *hosted,
            None => {
                let hosted = s3::s3_instance_installed(&security.db, &row.instance_id)?
                    && s3::s3_instance_nodes(&security.db, &row.instance_id)?
                        .contains(peer_node_id);
                hosts.insert(row.instance_id.clone(), hosted);
                hosted
            }
        };
        if !hosted {
            continue;
        }
        let opened = match security.settings_cipher().decrypt_bound(
            &row.encrypted_key,
            &s3::instance_key_context(&row.instance_id, &row.kind, &row.key_id),
        ) {
            Ok(opened) if opened.bound => Zeroizing::new(opened.value),
            _ => {
                warn!(instance = %row.instance_id, key = %row.key_id, "shared secrets: s3 instance key cannot be opened, not sent");
                continue;
            }
        };
        let sealed = security.seal_for_peer(
            peer_node_id,
            &s3_instance_key_seal_context(&row.instance_id, &row.kind, &row.key_id),
            opened.as_bytes(),
        )?;
        out.push(S3InstanceKeyEntry {
            instance_id: row.instance_id,
            kind: row.kind,
            key_id: row.key_id,
            created_at_ms: row.created_at,
            retired_at_ms: row.retired_at,
            sealed,
        });
    }
    Ok(out)
}

/// Stores an S3 instance key this node does not hold, takes over the
/// retirement of one it holds, or replaces a held copy that does not open
/// here, when this node hosts the instance. A key may not claim to come from
/// the future (it would become the current one everywhere). Every adoption
/// leaves an audit row `s3.instance_key.adopt` naming the sender (no key
/// material).
fn adopt_s3_instance_key(
    security: &MeshSecurity,
    sender_node_id: &str,
    entry: S3InstanceKeyEntry,
    now_ms: i64,
) -> Result<bool> {
    use repository::s3;
    if [&entry.instance_id, &entry.key_id]
        .iter()
        .any(|id| id.is_empty() || id.len() > MAX_ORG_ID_BYTES)
        || !crate::s3::security::KINDS.contains(&entry.kind.as_str())
    {
        return Ok(false);
    }
    if !s3::s3_instance_installed(&security.db, &entry.instance_id)? {
        return Ok(false);
    }
    let local = crate::s3::local_node_id();
    if !s3::s3_instance_nodes(&security.db, &entry.instance_id)?.contains(&local) {
        return Ok(false);
    }
    if entry.created_at_ms > now_ms + MAX_VERSION_LEAD_MS
        || entry
            .retired_at_ms
            .is_some_and(|r| r > now_ms + MAX_VERSION_LEAD_MS)
    {
        warn!(peer = %sender_node_id, instance = %entry.instance_id, key = %entry.key_id, "shared secrets: s3 instance key dated ahead of the local clock, refused");
        return Ok(false);
    }
    let context = s3::instance_key_context(&entry.instance_id, &entry.kind, &entry.key_id);
    let held = s3::s3_instance_key_list(&security.db, Some(&entry.instance_id))?
        .into_iter()
        .find(|k| k.kind == entry.kind && k.key_id == entry.key_id);
    let peer_value = || -> Result<Zeroizing<String>> {
        let opened = Zeroizing::new(security.open_from_peer(
            sender_node_id,
            &s3_instance_key_seal_context(&entry.instance_id, &entry.kind, &entry.key_id),
            &entry.sealed,
        )?);
        let value = std::str::from_utf8(&opened)
            .map_err(|_| anyhow::anyhow!("s3 instance key is not UTF-8"))?;
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            anyhow::bail!("s3 instance key is not 32 bytes of hex");
        }
        Ok(Zeroizing::new(value.to_string()))
    };
    let peer_key = || -> Result<String> {
        security
            .settings_cipher()
            .encrypt_bound(&peer_value()?, &context)
    };
    let (changed, what) = match held {
        Some(k) => {
            let opens = security
                .settings_cipher()
                .decrypt_bound(&k.encrypted_key, &context)
                .map(|o| {
                    let _wiped = Zeroizing::new(o.value);
                    o.bound
                })
                .unwrap_or(false);
            let retire = k.retired_at.is_none() && entry.retired_at_ms.is_some();
            if opens {
                // Only the retirement can change; the key itself never does.
                if !retire {
                    return Ok(false);
                }
                let row = s3::DbS3InstanceKey {
                    retired_at: entry.retired_at_ms,
                    ..k
                };
                (s3::s3_instance_key_adopt(&security.db, &row)?, "retired")
            } else {
                // A copy that does not open here (sealed under another
                // cipher, damaged) is never used; the peer's copy of the
                // same key replaces it, or the node could never read the
                // data under it again.
                let row = s3::DbS3InstanceKey {
                    encrypted_key: peer_key()?,
                    ..k.clone()
                };
                #[cfg(test)]
                test_hooks::before_replace();
                // Only the copy read above is replaced: one an import or
                // another peer repaired meanwhile stays (review S3-6-3 W10).
                let replaced =
                    s3::s3_instance_key_replace_sealed_if(&security.db, &row, &k.encrypted_key)?;
                if !replaced {
                    let now_held = s3::s3_instance_key_list(&security.db, Some(&entry.instance_id))?
                        .into_iter()
                        .find(|h| h.kind == entry.kind && h.key_id == entry.key_id);
                    let differs = now_held.and_then(|h| {
                        security
                            .settings_cipher()
                            .decrypt_bound(&h.encrypted_key, &context)
                            .ok()
                            .filter(|o| o.bound)
                            .map(|o| Zeroizing::new(o.value))
                    });
                    if let Some(held) = differs {
                        if *held != *peer_value()? {
                            warn!(peer = %sender_node_id, instance = %entry.instance_id, key = %entry.key_id, "shared secrets: s3 instance key differs from the peer's copy of the same id, kept");
                            repository::log_audit(
                                &security.db,
                                None,
                                Some(&entry.instance_id),
                                "s3.instance_key.conflict",
                                Some(&format!("s3_instance:{}", entry.instance_id)),
                                Some(
                                    &serde_json::json!({
                                        "kind": entry.kind,
                                        "key_id": entry.key_id,
                                        "from_node": sender_node_id,
                                    })
                                    .to_string(),
                                ),
                                None,
                                Some(&local),
                            )?;
                        }
                    }
                    return Ok(false);
                }
                if retire {
                    s3::s3_instance_key_adopt(
                        &security.db,
                        &s3::DbS3InstanceKey {
                            retired_at: entry.retired_at_ms,
                            ..row
                        },
                    )?;
                }
                (replaced, "replaced")
            }
        }
        None => {
            let row = s3::DbS3InstanceKey {
                instance_id: entry.instance_id.clone(),
                kind: entry.kind.clone(),
                key_id: entry.key_id.clone(),
                encrypted_key: peer_key()?,
                created_at: entry.created_at_ms,
                retired_at: entry.retired_at_ms,
            };
            (s3::s3_instance_key_adopt(&security.db, &row)?, "added")
        }
    };
    if changed {
        repository::log_audit(
            &security.db,
            None,
            Some(&entry.instance_id),
            "s3.instance_key.adopt",
            Some(&format!("s3_instance:{}", entry.instance_id)),
            Some(
                &serde_json::json!({
                    "kind": entry.kind,
                    "key_id": entry.key_id,
                    "change": what,
                    "sender": sender_node_id,
                    "created_at": entry.created_at_ms,
                    "retired_at": entry.retired_at_ms,
                })
                .to_string(),
            ),
            None,
            Some(&local),
        )?;
    }
    Ok(changed)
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
    let s3_key_secrets = match s3_key_secret_entries(security, peer_node_id) {
        Ok(entries) => entries,
        Err(e) => {
            warn!(peer = %peer_node_id, "shared secrets: s3 key secrets not sent: {e}");
            Vec::new()
        }
    };
    let s3_instance_keys = match s3_instance_key_entries(security, peer_node_id) {
        Ok(entries) => entries,
        Err(e) => {
            warn!(peer = %peer_node_id, "shared secrets: s3 instance keys not sent: {e}");
            Vec::new()
        }
    };
    let s3_purged_instances = match s3_purged_instances(security, peer_node_id) {
        Ok(ids) => ids,
        Err(e) => {
            warn!(peer = %peer_node_id, "shared secrets: s3 purges not sent: {e}");
            Vec::new()
        }
    };
    let external_service_secrets = match external_service_secret_entries(security, peer_node_id) {
        Ok(entries) => entries,
        Err(e) => {
            warn!(peer = %peer_node_id, "shared secrets: external service secrets not sent: {e}");
            Vec::new()
        }
    };
    Ok((!entries.is_empty()
        || !external_service_secrets.is_empty()
        || !bus_hash_keys.is_empty()
        || !bus_bridge_secrets.is_empty()
        || !s3_key_secrets.is_empty()
        || !s3_instance_keys.is_empty()
        || !s3_purged_instances.is_empty())
    .then_some(SharedSecretsSyncPayload {
        entries,
        bus_hash_keys,
        bus_bridge_secrets,
        s3_key_secrets,
        s3_instance_keys,
        s3_purged_instances,
        external_service_secrets,
    }))
}

/// Most purges one frame carries or one ingest applies.
const MAX_S3_PURGES: usize = 4096;

/// Where the next frame from this node to a peer continues the purge list,
/// by (this node, peer). A list longer than one frame goes out a page at a
/// time and starts over once its end was sent (review S3-6-4): every purge
/// reaches every peer, however many there are.
static S3_PURGE_CURSORS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
> = std::sync::LazyLock::new(Default::default);

/// The next page of removed S3 instances whose keys were purged here or
/// reached this node as purged (audit S3-6-3 N29), for `peer_node_id`.
fn s3_purged_instances(security: &MeshSecurity, peer_node_id: &str) -> Result<Vec<String>> {
    let pair = (security.ed25519_public_key_hex(), peer_node_id.to_string());
    let mut cursors = S3_PURGE_CURSORS.lock().unwrap_or_else(|e| e.into_inner());
    let after = cursors.get(&pair).cloned().unwrap_or_default();
    let page = |after: &str| {
        repository::s3::s3_removed_instance_purges_page(&security.db, after, MAX_S3_PURGES)
    };
    let mut ids = page(&after)?;
    if ids.is_empty() && !after.is_empty() {
        ids = page("")?;
    }
    match ids.last() {
        Some(last) if ids.len() == MAX_S3_PURGES => {
            cursors.insert(pair, last.clone());
        }
        _ => {
            cursors.remove(&pair);
        }
    }
    Ok(ids)
}

/// Only the bridge secrets, S3 key secrets, S3 instance keys and external
/// service secrets `peer_node_id` may hold, for the periodic anti-entropy push (the fleet
/// secrets and hash keys travel on connect and on change). `None` when there
/// is nothing to send.
pub fn build_bridge_secrets_for_peer(
    security: &MeshSecurity,
    peer_node_id: &str,
) -> Result<Option<SharedSecretsSyncPayload>> {
    let bus_bridge_secrets = bridge_secret_entries(security, peer_node_id)?;
    let s3_key_secrets = s3_key_secret_entries(security, peer_node_id)?;
    let s3_instance_keys = s3_instance_key_entries(security, peer_node_id)?;
    let s3_purged_instances = s3_purged_instances(security, peer_node_id)?;
    let external_service_secrets = external_service_secret_entries(security, peer_node_id)?;
    Ok((!bus_bridge_secrets.is_empty()
        || !external_service_secrets.is_empty()
        || !s3_key_secrets.is_empty()
        || !s3_instance_keys.is_empty()
        || !s3_purged_instances.is_empty())
    .then_some(SharedSecretsSyncPayload {
        entries: Vec::new(),
        bus_hash_keys: Vec::new(),
        bus_bridge_secrets,
        s3_key_secrets,
        s3_instance_keys,
        s3_purged_instances,
        external_service_secrets,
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
    for entry in payload.external_service_secrets {
        match adopt_external_service_secret(security, sender_node_id, entry, now_ms) {
            Ok(true) => adopted += 1,
            Ok(false) => {}
            Err(e) => warn!(peer = %sender_node_id, "shared secrets: external service: {e}"),
        }
    }
    for entry in payload.s3_key_secrets {
        match adopt_s3_key_secret(security, sender_node_id, entry) {
            Ok(true) => adopted += 1,
            Ok(false) => {}
            Err(e) => warn!(peer = %sender_node_id, "shared secrets: s3 key secret: {e}"),
        }
    }
    let mut with_new_keys = std::collections::BTreeSet::new();
    for entry in payload.s3_instance_keys {
        let instance_id = entry.instance_id.clone();
        match adopt_s3_instance_key(security, sender_node_id, entry, now_ms) {
            Ok(true) => {
                adopted += 1;
                with_new_keys.insert(instance_id);
            }
            Ok(false) => {}
            Err(e) => warn!(peer = %sender_node_id, "shared secrets: s3 instance key: {e}"),
        }
    }
    // A new host waits for these keys.
    for instance_id in with_new_keys {
        crate::s3::hosts_changed(&security.db, &instance_id);
    }
    // A purge an administrator made on another node takes this node's copies
    // of those keys too, but not at once (audits S3-6-3 N29, S3-6-4 N36).
    let local = crate::s3::local_node_id();
    for instance_id in payload.s3_purged_instances.into_iter().take(MAX_S3_PURGES) {
        if instance_id.is_empty() || instance_id.len() > MAX_ORG_ID_BYTES {
            continue;
        }
        match repository::s3::s3_key_purge_from_peer(
            &security.db,
            &instance_id,
            sender_node_id,
            &local,
            now_ms,
        ) {
            Ok(_) => {}
            Err(e) => warn!(peer = %sender_node_id, instance = %instance_id, "shared secrets: s3 purge: {e}"),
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
    // A node of an earlier version does not say the place: there the secret goes
    // with the bridge, whatever its address.
    let place = if entry.place.is_empty() {
        repository::bus_bridges::bus_bridge_get(
            &security.db,
            &entry.instance_id,
            &entry.org_id,
            &entry.bridge_id,
        )?
        .map(|bridge| crate::bus::bridge::store::place(&bridge))
        .unwrap_or_default()
    } else {
        entry.place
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
            place,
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
    fn the_login_of_an_external_service_reaches_a_peer_that_knows_the_service() {
        use crate::external_services::{ExternalServices, OpenError};
        use repository::external_services as services;
        use tentaflow_protocol::{ExternalServiceForm, ExternalServiceLogin};

        let (sender, receiver) = (node(), node());
        trust(&sender, &receiver, true);
        trust(&receiver, &sender, true);
        let sender_id = sender.ed25519_public_key_hex();
        let receiver_id = receiver.ed25519_public_key_hex();
        let of = |node: &MeshSecurity, id: &str| {
            let cipher = node.settings_cipher().clone();
            ExternalServices::new(node.db.clone(), cipher, id.to_string())
        };
        let form = ExternalServiceForm {
            name: "Laboratorium".into(),
            base_url: "https://lab.example.com/api".into(),
            login: ExternalServiceLogin::Bearer,
            enabled: true,
            ..Default::default()
        };
        let org = crate::services::org::DEFAULT_ORG_ID;
        let id = of(&sender, &sender_id).save(org, None, 0, form.clone(), Some("s3cret-token"), "admin").unwrap();

        let frame = || build_for_peer(&sender, &receiver_id).unwrap().expect("payload");
        assert!(!format!("{:?}", frame()).contains("s3cret-token"));
        ingest(&receiver, &sender_id, frame(), now_ms()).unwrap();
        assert!(services::secret(&receiver.db, &id, "token").unwrap().is_none(), "unknown service");

        let row = services::get(&sender.db, org, &id).unwrap().unwrap();
        let receive_row = |service: services::DbExternalService| {
            let row = services::ServiceWithFiles { service, files: None };
            repository::with_writer_tx(&receiver.db, |tx| services::upsert_tx(tx, &row)).unwrap();
        };
        receive_row(row);
        assert_eq!(ingest(&receiver, &sender_id, frame(), now_ms()).unwrap(), 1);
        assert!(!of(&receiver, &receiver_id).detail(org, &id).unwrap().unwrap().secret_missing);
        assert!(of(&receiver, &receiver_id).load(org, &id).is_ok(), "opens with the node's own key");
        assert_eq!(ingest(&receiver, &sender_id, frame(), now_ms()).unwrap(), 0, "adopted once");

        // The service moves. Its row and its password travel apart, so either
        // may be first; a password is never used at the other address.
        let moved = |address: &str, secret: &str| {
            let stamp = of(&sender, &sender_id).detail(org, &id).unwrap().unwrap().updated_at_ms;
            let form = ExternalServiceForm { base_url: address.into(), ..form.clone() };
            of(&sender, &sender_id).save(org, Some(&id), stamp, form, Some(secret), "admin").unwrap();
            services::get(&sender.db, org, &id).unwrap().unwrap()
        };
        let refused = |when: &str| {
            let node = of(&receiver, &receiver_id);
            assert_eq!(node.load(org, &id).unwrap_err(), OpenError::SecretMissing, "{when}");
            assert!(node.list(org, None).unwrap()[0].secret_missing, "{when}");
        };
        let row = moved("https://second.example.com/api", "password-of-the-second");
        receive_row(row);
        refused("the row came first");
        assert_eq!(ingest(&receiver, &sender_id, frame(), now_ms()).unwrap(), 1);
        assert!(of(&receiver, &receiver_id).load(org, &id).is_ok());

        let row = moved("https://third.example.com/api", "password-of-the-third");
        assert_eq!(ingest(&receiver, &sender_id, frame(), now_ms()).unwrap(), 1);
        refused("the password came first");
        receive_row(row);
        assert!(of(&receiver, &receiver_id).load(org, &id).is_ok());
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

    // ---- TentaBus F4 B7: per-organization hash keys -------------------------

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
            store::create_bridge(&origin.db, INSTANCE, ORG, &config, Actor::default(), &[]).unwrap();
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

    /// The bridge row as it is replicated to `n`, connecting to `host`.
    fn bridge_row_at(n: &MeshSecurity, row: &DbBusBridge, host: &str) -> DbBusBridge {
        let conn = n.db.write().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO addons (addon_id, name, version, package_id) VALUES (?1, 'Bus', '1', 'tentabus')",
            [INSTANCE],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, \
             environment, endpoint_json, tls_json, auth_json, limits_json, routes_json, key_uid, \
             created_by, created_at_ms, updated_at_ms, generation) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8, ?9, NULL, ?10, ?11, NULL, 1, 2, 2)",
            rusqlite::params![
                row.instance_id,
                row.org_id,
                row.bridge_id,
                row.name,
                row.kind,
                row.environment,
                serde_json::json!({ "hosts": [host] }).to_string(),
                row.tls_json,
                row.auth_json,
                row.routes_json,
                row.key_uid,
            ],
        )
        .unwrap();
        drop(conn);
        bridges::bus_bridge_get(&n.db, INSTANCE, ORG, &row.bridge_id)
            .unwrap()
            .unwrap()
    }

    /// The row of a bridge and its password reach another node one after the
    /// other. In whichever order they come, the password goes only to the
    /// address it was entered for.
    #[test]
    fn a_password_never_follows_a_bridge_to_another_address() {
        let (origin, receiver) = (node(), node());
        let (origin_id, receiver_id) = (
            origin.ed25519_public_key_hex(),
            receiver.ed25519_public_key_hex(),
        );
        trust(&origin, &receiver, true);
        trust(&receiver, &origin, true);
        assign(&origin, &origin_id, &[&receiver_id]);
        let set = |password: &str, bridge: &DbBusBridge| {
            store::secret_set(
                &origin.db,
                origin.settings_cipher(),
                INSTANCE,
                ORG,
                &bridge.bridge_id,
                "password",
                BridgeSecret::new(password.to_string()),
                Actor::default(),
            )
            .unwrap();
        };
        let send = |change: fn(&mut BusBridgeSecretEntry)| {
            let mut payload = build_for_peer(&origin, &receiver_id)
                .unwrap()
                .expect("payload");
            payload.bus_bridge_secrets.iter_mut().for_each(change);
            ingest(&receiver, &origin_id, payload, now_ms()).unwrap()
        };
        let password = |bridge: &DbBusBridge| {
            store::secret_get(&receiver.db, receiver.settings_cipher(), bridge, "password")
                .unwrap()
                .map(|secret| secret.expose().to_string())
        };
        let created = bridge_with_secret(&origin);
        let old = bridge_row_at(&origin, &created, "Old.example:1883");
        set("old", &old);
        let there = bridge_row_at(&receiver, &created, "old.example:1883");
        assert_eq!(send(|_| ()), 1);
        assert_eq!(password(&there).as_deref(), Some("old"));

        // The new address comes first: the password held is of the old one.
        let moved = bridge_row_at(&receiver, &created, "new.example:1883");
        assert_eq!(password(&moved), None);
        assert!(!store::secret_known(&receiver.db, &moved, "password").unwrap());
        assert!(store::secret_meta(&receiver.db, &moved).unwrap().is_empty());
        let new = bridge_row_at(&origin, &created, "new.example:1883");
        set("new", &new);
        assert_eq!(send(|_| ()), 1);
        assert_eq!(password(&moved).as_deref(), Some("new"));

        // The new password comes first: the bridge still goes to another address.
        let behind = bridge_row_at(&receiver, &created, "old.example:1883");
        assert_eq!(password(&behind), None);

        // A node of an earlier version says no address: then it is the one held here.
        set("newer", &new);
        assert_eq!(send(|entry| entry.place.clear()), 1);
        assert_eq!(password(&behind).as_deref(), Some("newer"));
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

    // ---- S3 instance keys (S3-6 audit W7, P9) --------------------------------

    const S3_INSTANCE: &str = "s3-0000aaaa";

    /// The instance installed on `n`, hosted by the nodes listed.
    fn s3_hosts(n: &MeshSecurity, hosts: &[&str]) {
        let conn = n.db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO addons (addon_id, name, version, package_id) VALUES (?1, 'S3', '1', ?2)",
            rusqlite::params![S3_INSTANCE, repository::s3::S3_PACKAGE_ID],
        )
        .unwrap();
        for h in hosts {
            conn.execute(
                "INSERT OR REPLACE INTO addon_config (addon_id, key, value, is_secret) VALUES (?1, ?2, '{}', 0)",
                rusqlite::params![
                    S3_INSTANCE,
                    format!("{}{h}", repository::s3::S3_NODE_SETTINGS_PREFIX)
                ],
            )
            .unwrap();
        }
    }

    fn s3_keys(n: &MeshSecurity) -> Vec<repository::s3::DbS3InstanceKey> {
        repository::s3::s3_instance_key_list(&n.db, Some(S3_INSTANCE)).unwrap()
    }

    fn adopt_audits(n: &MeshSecurity) -> Vec<String> {
        let conn = n.db.read().unwrap();
        let mut st = conn
            .prepare("SELECT COALESCE(details, '') FROM audit_log WHERE action = 's3.instance_key.adopt'")
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// Only a host of the instance takes its keys; a key dated in the future
    /// is refused; an adopted key leaves an audit row naming the sender; a
    /// held copy that does not open here is replaced by the peer's copy on
    /// the next round.
    #[test]
    fn s3_instance_keys_go_only_to_hosting_nodes_and_heal_unopenable_copies() {
        // "This node hosts the instance" reads the process-wide node id,
        // which fixtures elsewhere in this binary set (only under this
        // lock): held so the id cannot change halfway through.
        let _home = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let here = crate::s3::local_node_id();
        let (origin, receiver) = (node(), node());
        let (origin_id, receiver_id) = (
            origin.ed25519_public_key_hex(),
            receiver.ed25519_public_key_hex(),
        );
        trust(&origin, &receiver, true);
        trust(&receiver, &origin, true);
        s3_hosts(&origin, &[&here, &receiver_id]);
        crate::s3::security::create_first(&origin.db, origin.settings_cipher(), S3_INSTANCE, "kek")
            .unwrap();
        let key_id = s3_keys(&origin)[0].key_id.clone();
        let payload = || {
            build_for_peer(&origin, &receiver_id)
                .unwrap()
                .expect("payload")
        };
        assert_eq!(payload().s3_instance_keys.len(), 1);

        // The receiver does not host the instance (as far as it knows):
        // nothing stored, nothing audited.
        s3_hosts(&receiver, &[&origin_id]);
        assert_eq!(
            ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(),
            0
        );
        assert!(s3_keys(&receiver).is_empty());
        assert!(adopt_audits(&receiver).is_empty());

        // A key from a year ahead is refused.
        s3_hosts(&receiver, &[&here, &origin_id]);
        let mut ahead = payload();
        ahead.s3_instance_keys[0].created_at_ms = now_ms() + 365 * 86_400_000;
        assert_eq!(ingest(&receiver, &origin_id, ahead, now_ms()).unwrap(), 0);
        assert!(s3_keys(&receiver).is_empty());

        // Dated now: adopted and audited with the sender.
        assert_eq!(
            ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(),
            1
        );
        let held = s3_keys(&receiver);
        assert_eq!(held.len(), 1);
        let audits = adopt_audits(&receiver);
        assert_eq!(audits.len(), 1);
        assert!(
            audits[0].contains(&origin_id) && audits[0].contains(&key_id),
            "{}",
            audits[0]
        );
        let opened =
            crate::s3::security::load_keys(&receiver.db, receiver.settings_cipher(), S3_INSTANCE)
                .unwrap();
        let want =
            crate::s3::security::load_keys(&origin.db, origin.settings_cipher(), S3_INSTANCE)
                .unwrap();
        assert_eq!(
            *opened[0].key.as_ref().unwrap().0,
            *want[0].key.as_ref().unwrap().0
        );
        // The same entry again changes nothing.
        assert_eq!(
            ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(),
            0
        );

        // The receiver's copy stops opening (sealed under another cipher):
        // the next round from a host replaces it.
        let other = crate::crypto::SettingsCipher::new(&[9u8; 32]);
        let mut broken = held[0].clone();
        broken.encrypted_key = other
            .encrypt_bound(
                &"00".repeat(32),
                &repository::s3::instance_key_context(S3_INSTANCE, "kek", &key_id),
            )
            .unwrap();
        repository::s3::s3_instance_key_replace_sealed(&receiver.db, &broken).unwrap();
        let unopened =
            crate::s3::security::load_keys(&receiver.db, receiver.settings_cipher(), S3_INSTANCE)
                .unwrap();
        assert!(unopened[0].key.is_none());
        assert_eq!(
            ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(),
            1
        );
        let healed =
            crate::s3::security::load_keys(&receiver.db, receiver.settings_cipher(), S3_INSTANCE)
                .unwrap();
        assert_eq!(
            *healed[0].key.as_ref().unwrap().0,
            *want[0].key.as_ref().unwrap().0
        );
        assert!(adopt_audits(&receiver)
            .iter()
            .any(|a| a.contains("replaced")));
    }

    /// The first host makes the keys of the instance when another one joins,
    /// the new one makes none, and a host removed from the mesh is sent
    /// nothing more.
    #[test]
    fn the_first_host_makes_the_keys_and_a_node_removed_from_the_mesh_gets_none() {
        use crate::s3::security::{ensure_first_keys, KINDS};
        let _home = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let here = crate::s3::local_node_id();
        let (origin, joiner) = (node(), node());
        let (origin_id, joiner_id) = (
            origin.ed25519_public_key_hex(),
            joiner.ed25519_public_key_hex(),
        );
        trust(&origin, &joiner, true);
        trust(&joiner, &origin, true);
        let keys = |n: &MeshSecurity| {
            ensure_first_keys(&n.db, n.settings_cipher(), S3_INSTANCE).unwrap();
            s3_keys(n).len()
        };
        // Hosts that began at one time are ordered by their ids, which are
        // random here.
        let later_host = |n: &MeshSecurity, host: &str| {
            let since = "UPDATE addon_config SET value = '{\"host_since\": 5}' \
                         WHERE key LIKE '%' || ?1";
            n.db.write().unwrap().execute(since, [host]).unwrap();
        };
        s3_hosts(&joiner, &[&origin_id, &here]);
        later_host(&joiner, &here);
        assert_eq!(keys(&joiner), 0, "the first host makes them");
        s3_hosts(&origin, &[&here]);
        assert_eq!(keys(&origin), 0, "nobody waits for them yet");
        s3_hosts(&origin, &[&joiner_id]);
        later_host(&origin, &joiner_id);
        assert_eq!(keys(&origin), KINDS.len());
        let payload = build_for_peer(&origin, &joiner_id).unwrap().expect("payload");
        ingest(&joiner, &origin_id, payload, now_ms()).unwrap();
        assert_eq!(s3_keys(&joiner).len(), KINDS.len());

        origin.revoke_trust(&joiner_id, None).unwrap();
        assert!(!repository::s3::s3_instance_nodes(&origin.db, S3_INSTANCE)
            .unwrap()
            .contains(&joiner_id));
        assert!(s3_instance_key_entries(&origin, &joiner_id).unwrap().is_empty());
    }

    /// A removed instance (its keys stay here, owner decision P13).
    fn s3_removed(n: &MeshSecurity, org: &str) {
        crate::s3::security::create_first(&n.db, n.settings_cipher(), S3_INSTANCE, "kek").unwrap();
        n.db.write()
            .unwrap()
            .execute(
                "INSERT INTO s3_removed_instances (instance_id, org_id, removed_at, org_trusted) \
                 VALUES (?1, ?2, 1, 1)",
                rusqlite::params![S3_INSTANCE, org],
            )
            .unwrap();
    }

    /// Audit S3-6-3 N28: the keys of a removed instance go to nobody, also
    /// not to a node with a host row for it; while the instance was
    /// installed they went to its hosts.
    #[test]
    fn keys_of_a_removed_instance_are_sent_to_no_host() {
        let (origin, receiver) = (node(), node());
        let receiver_id = receiver.ed25519_public_key_hex();
        trust(&origin, &receiver, true);
        trust(&receiver, &origin, true);
        s3_hosts(&origin, &[&receiver_id]);
        crate::s3::security::create_first(&origin.db, origin.settings_cipher(), S3_INSTANCE, "kek")
            .unwrap();
        let sent = |n: &MeshSecurity| {
            build_for_peer(n, &receiver_id)
                .unwrap()
                .map_or(0, |p| p.s3_instance_keys.len())
        };
        assert_eq!(sent(&origin), 1);
        // Removed: the addons row goes, the host row an announcement left
        // (or a node wrote afterwards) stays.
        origin
            .db
            .write()
            .unwrap()
            .execute("DELETE FROM addons WHERE addon_id = ?1", [S3_INSTANCE])
            .unwrap();
        assert_eq!(sent(&origin), 0);
        assert_eq!(
            build_bridge_secrets_for_peer(&origin, &receiver_id)
                .unwrap()
                .map_or(0, |p| p.s3_instance_keys.len()),
            0
        );
    }

    /// Audits S3-6-3 N29, S3-6-4 N36: a purge reaches the other nodes and
    /// deletes nothing at once: after the grace period the receiver deletes
    /// its copies of the keys with an audit entry naming the sender, and
    /// passes the purge on, unless an administrator stopped it; an installed
    /// instance of that id keeps its keys.
    #[test]
    fn a_purge_of_removed_instance_keys_reaches_every_node() {
        let _home = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (origin, receiver, third) = (node(), node(), node());
        let (origin_id, receiver_id) = (
            origin.ed25519_public_key_hex(),
            receiver.ed25519_public_key_hex(),
        );
        trust(&origin, &receiver, true);
        trust(&receiver, &origin, true);
        s3_removed(&origin, "org-1");
        s3_removed(&receiver, "org-1");
        let scope = repository::s3::RemovedScope {
            org_admin_of: Some("org-1"),
            platform_admin: false,
        };
        assert_eq!(
            repository::s3::s3_removed_instance_purge(&origin.db, S3_INSTANCE, scope, Some("u"), None)
                .unwrap(),
            Some(1)
        );
        let payload = build_for_peer(&origin, &receiver_id).unwrap().expect("payload");
        assert_eq!(payload.s3_purged_instances, vec![S3_INSTANCE.to_string()]);
        let at = now_ms();
        let grace = repository::s3::KEY_PURGE_GRACE_MS;
        let pending = || {
            repository::s3::s3_removed_instance_list(&receiver.db).unwrap()[0]
                .pending_purge
                .clone()
        };
        let carried_out =
            |now: i64| repository::s3::s3_key_purges_due(&receiver.db, "here", now).unwrap();
        // The keys stay for the grace period.
        ingest(&receiver, &origin_id, payload.clone(), at).unwrap();
        assert_eq!(pending().unwrap().from_node, origin_id);
        assert!(carried_out(at + grace - 1).is_empty());
        // Stopped, and the same request again does not start it again.
        assert!(
            repository::s3::s3_key_purge_stop(&receiver.db, S3_INSTANCE, scope, "u", "here")
                .unwrap()
        );
        ingest(&receiver, &origin_id, payload.clone(), at).unwrap();
        assert!(carried_out(at + 2 * grace).is_empty());
        assert_eq!(s3_keys(&receiver).len(), 1);
        // Not stopped: carried out when the time is over.
        receiver
            .db
            .write()
            .unwrap()
            .execute("DELETE FROM s3_pending_key_purges", [])
            .unwrap();
        ingest(&receiver, &origin_id, payload.clone(), at).unwrap();
        assert_eq!(carried_out(at + grace), [S3_INSTANCE]);
        assert!(s3_keys(&receiver).is_empty());
        assert!(repository::s3::s3_removed_instance_list(&receiver.db)
            .unwrap()
            .is_empty());
        let audit: String = receiver
            .db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 's3.removed_instance.keys_purge'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(audit.contains(&origin_id), "{audit}");
        // The receiver passes it on.
        assert_eq!(
            repository::s3::s3_removed_instance_purges_page(&receiver.db, "", 10).unwrap(),
            vec![S3_INSTANCE.to_string()]
        );
        // A node where an instance of that id is installed keeps its keys.
        trust(&third, &origin, true);
        s3_hosts(&third, &[]);
        crate::s3::security::create_first(&third.db, third.settings_cipher(), S3_INSTANCE, "kek")
            .unwrap();
        assert_eq!(ingest(&third, &origin_id, payload, now_ms()).unwrap(), 0);
        assert_eq!(s3_keys(&third).len(), 1);
    }

    /// Review S3-6-4: a purge list longer than one frame goes to a peer a
    /// page per frame, the next page in the next frame, and starts over
    /// once its end was sent: no purge is left out for good.
    #[test]
    fn a_long_purge_list_reaches_a_peer_page_by_page() {
        let (origin, receiver) = (node(), node());
        trust(&origin, &receiver, true);
        let peer = receiver.ed25519_public_key_hex();
        let total = MAX_S3_PURGES + 1;
        {
            let mut conn = origin.db.write().unwrap();
            let tx = conn.transaction().unwrap();
            for i in 0..total {
                tx.execute(
                    "INSERT INTO s3_removed_instance_purges (instance_id, purged_at, purged_by) \
                     VALUES (?1, 1, 'u')",
                    [format!("s3-{i:08}")],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let first = build_for_peer(&origin, &peer).unwrap().expect("payload");
        assert_eq!(first.s3_purged_instances.len(), MAX_S3_PURGES);
        assert_eq!(first.s3_purged_instances[0], "s3-00000000");
        let second = build_bridge_secrets_for_peer(&origin, &peer)
            .unwrap()
            .expect("payload");
        assert_eq!(
            second.s3_purged_instances,
            vec![format!("s3-{:08}", total - 1)]
        );
        let third = build_for_peer(&origin, &peer).unwrap().expect("payload");
        assert_eq!(third.s3_purged_instances, first.s3_purged_instances);
    }

    /// Review S3-6-3 W10: a held copy repaired between the read and the
    /// write (an import, another peer) is not overwritten by the peer's
    /// copy; a repaired copy that holds other key bytes under the same id
    /// is kept and reported as a conflict.
    #[test]
    fn a_copy_repaired_meanwhile_is_not_overwritten_by_mesh() {
        let _home = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let here = crate::s3::local_node_id();
        let (origin, receiver) = (node(), node());
        let (origin_id, receiver_id) = (
            origin.ed25519_public_key_hex(),
            receiver.ed25519_public_key_hex(),
        );
        trust(&origin, &receiver, true);
        trust(&receiver, &origin, true);
        s3_hosts(&origin, &[&here, &receiver_id]);
        s3_hosts(&receiver, &[&here, &origin_id]);
        crate::s3::security::create_first(&origin.db, origin.settings_cipher(), S3_INSTANCE, "kek")
            .unwrap();
        let payload = || build_for_peer(&origin, &receiver_id).unwrap().expect("payload");
        assert_eq!(ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(), 1);
        let key_id = s3_keys(&receiver)[0].key_id.clone();
        let context = repository::s3::instance_key_context(S3_INSTANCE, "kek", &key_id);
        let value = crate::s3::security::load_keys(&origin.db, origin.settings_cipher(), S3_INSTANCE)
            .unwrap()[0]
            .key
            .as_ref()
            .map(|k| hex::encode(*k.0))
            .unwrap();
        let break_copy = || {
            let mut broken = s3_keys(&receiver)[0].clone();
            broken.encrypted_key = crate::crypto::SettingsCipher::new(&[9u8; 32])
                .encrypt_bound(&"00".repeat(32), &context)
                .unwrap();
            repository::s3::s3_instance_key_replace_sealed(&receiver.db, &broken).unwrap();
        };
        let repair_with = |hex_value: String| {
            let db = receiver.db.clone();
            let cipher = receiver.settings_cipher().clone();
            let context = context.clone();
            move || {
                let mut row =
                    repository::s3::s3_instance_key_list(&db, Some(S3_INSTANCE)).unwrap()[0].clone();
                row.encrypted_key = cipher.encrypt_bound(&hex_value, &context).unwrap();
                repository::s3::s3_instance_key_replace_sealed(&db, &row).unwrap();
            }
        };
        // Repaired with the same key meanwhile: the repair stays.
        break_copy();
        test_hooks::on_before_replace(repair_with(value.clone()));
        let before = s3_keys(&receiver)[0].encrypted_key.clone();
        assert_eq!(ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(), 0);
        let repaired = s3_keys(&receiver)[0].encrypted_key.clone();
        assert_ne!(repaired, before);
        let conflicts = || {
            receiver
                .db
                .read()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM audit_log WHERE action = 's3.instance_key.conflict'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(conflicts(), 0);
        // Repaired meanwhile with other bytes under the same id: kept, and
        // reported.
        break_copy();
        test_hooks::on_before_replace(repair_with("11".repeat(32)));
        assert_eq!(ingest(&receiver, &origin_id, payload(), now_ms()).unwrap(), 0);
        let kept = crate::s3::security::load_keys(&receiver.db, receiver.settings_cipher(), S3_INSTANCE)
            .unwrap();
        assert_eq!(*kept[0].key.as_ref().unwrap().0, [0x11u8; 32]);
        assert_eq!(conflicts(), 1);
    }

}
