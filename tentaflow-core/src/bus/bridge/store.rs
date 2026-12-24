// =============================================================================
// File: bus/bridge/store.rs - bridge storage and lifecycle
// =============================================================================
// Composes the repository functions with the lifecycle rules of section 13:
// a bridge and its dedicated key are made and removed together, the key never
// has a token, and secrets are write-only (the only thing a caller meant for a
// UI can read back is `secret_meta`).
// =============================================================================

use crate::bus::topics;
use crate::crypto::SettingsCipher;
use crate::db::repository::bus_bridges::{
    self as repo, BridgeConfigUpdate, BridgeRepoError, DbBusBridge, DbBusBridgeSecret,
    LocalSecretAudit, SecretPut,
};
use crate::db::repository::{self, DbBusFieldPolicy};
use crate::db::DbPool;

use super::model::{self, BridgeConfig, BridgeModelError, BridgeSecret};
use super::supervisor::parse_hosts;
use super::KEY_NAME_PREFIX;

#[derive(Debug, thiserror::Error)]
pub enum BridgeStoreError {
    #[error(transparent)]
    Invalid(#[from] BridgeModelError),
    #[error("a bridge with this name already exists in the instance")]
    NameTaken,
    #[error("the bridge does not exist")]
    NotFound,
    #[error("the bridge was changed meanwhile")]
    Changed,
    #[error("name and kind of a bridge cannot be changed")]
    Immutable,
    #[error("organization {0} is deleted")]
    OrganizationDeleted(String),
    #[error("database error: {0}")]
    Db(String),
}

impl From<anyhow::Error> for BridgeStoreError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(deleted) = e.downcast_ref::<crate::db::repository::OrganizationDeleted>() {
            return BridgeStoreError::OrganizationDeleted(deleted.0.clone());
        }
        match e.downcast_ref::<BridgeRepoError>() {
            Some(BridgeRepoError::NameTaken) => BridgeStoreError::NameTaken,
            Some(BridgeRepoError::NotFound) => BridgeStoreError::NotFound,
            Some(BridgeRepoError::Changed) => BridgeStoreError::Changed,
            Some(BridgeRepoError::KeyProtected) | None => BridgeStoreError::Db(e.to_string()),
        }
    }
}

/// Who acts, for the audit rows the store writes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Actor<'a> {
    pub user_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeCreated {
    pub bridge_id: String,
    pub key_uid: String,
}

/// What a bridge delete removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeRemoval {
    pub key_uid: String,
    pub rights_removed: usize,
    pub policies_removed: usize,
    /// The key was not a bridge key and was left alone (audited).
    pub key_kept: bool,
}

/// Why the key of a bridge cannot act. Distinct on purpose: the runtime maps
/// each to its own state (a disabled key is an administrator's decision, a
/// missing one a broken bridge).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeKeyError {
    #[error("the key of the bridge is disabled")]
    Disabled,
    #[error("the key of the bridge does not exist")]
    Missing,
    #[error("the key is not a bridge key")]
    NotABridgeKey,
    /// The key could not be read (a database error): neither "disabled" nor
    /// "missing", and the runtime should retry rather than mark the bridge broken.
    #[error("the key could not be read: {0}")]
    Unavailable(String),
}

/// A secret as listed to a caller meant for a UI: that it is set, never what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretMeta {
    pub name: String,
    pub set_at_ms: i64,
    pub set_by: Option<String>,
}

pub fn key_name(bridge_name: &str) -> String {
    format!("{KEY_NAME_PREFIX}{bridge_name}")
}

/// Gives every route its time of creation: a route the stored configuration
/// already has, with the same topic and direction, keeps what it had (a client
/// cannot set or move it); a new one, or one whose topic or direction changed
/// under its id (a different stream, whose history is not the route's to
/// send), gets `now`. A stored route without a time stays without one.
fn stamp_new_routes(config: &mut BridgeConfig, held: &[model::BridgeRoute], now: i64) {
    for route in &mut config.routes {
        route.created_at_ms = match held.iter().find(|h| h.route_id == route.route_id) {
            Some(old) if old.topic == route.topic && old.direction == route.direction => {
                old.created_at_ms
            }
            _ => Some(now),
        };
    }
}

/// Makes the cursor topic of a Kafka bridge that has an in route (the row
/// only: its partition is placed by the first write). The topic exists from
/// the moment the route does, so that a cursor topic found missing later was
/// deleted, and the route stops with `cursor_lost` instead of starting again
/// at the end of its source. Nothing else makes this topic: a node whose
/// copy of the topics is behind must not make a second incarnation of it.
fn ensure_cursor_topic(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    config: &BridgeConfig,
) -> Result<(), BridgeStoreError> {
    let reads = config.kind == model::BridgeKind::Kafka
        && config
            .routes
            .iter()
            .any(|route| route.direction == model::RouteDirection::In);
    if !reads {
        return Ok(());
    }
    topics::create_internal_topic(
        pool,
        instance_id,
        org_id,
        &topics::bridge_cursor_topic_name(bridge_id),
        topics::bridge_cursor_options(),
        crate::services::environment::get_node_environment(pool),
        crate::bus::now_ms(),
    )
    .map(|_| ())
    .map_err(|e| BridgeStoreError::Db(format!("the cursor topic of the bridge: {e}")))
}

/// Creates a paused bridge and its key (no token, no rights) in one
/// transaction, with the audit rows `(action, details)` of what the author
/// decided with it (`decisions`): the record of a decision is there exactly
/// when the bridge is.
pub fn create_bridge(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    config: &BridgeConfig,
    actor: Actor<'_>,
    decisions: &[(String, String)],
) -> Result<BridgeCreated, BridgeStoreError> {
    config.validate()?;
    let now = crate::bus::now_ms();
    let mut config = config.clone();
    stamp_new_routes(&mut config, &[], now);
    let config = &config;
    let parts = config.to_json_parts()?;
    let bridge_id = uuid::Uuid::new_v4().to_string();
    ensure_cursor_topic(pool, instance_id, org_id, &bridge_id, config)?;
    let row = DbBusBridge {
        instance_id: instance_id.to_string(),
        org_id: org_id.to_string(),
        bridge_id,
        name: config.name.clone(),
        kind: config.kind.as_str().to_string(),
        enabled: false,
        environment: config.environment.clone(),
        endpoint_json: parts.endpoint_json,
        tls_json: parts.tls_json,
        auth_json: parts.auth_json,
        limits_json: parts.limits_json,
        routes_json: parts.routes_json,
        key_uid: String::new(),
        created_by: actor.user_id.map(str::to_string),
        created_at_ms: now,
        updated_at_ms: now,
        generation: 1,
    };
    let created = repo::bus_bridge_create_with_key(
        pool,
        row,
        &key_name(&config.name),
        actor.user_id,
        actor.node_id,
        decisions,
    )?;
    Ok(BridgeCreated {
        bridge_id: created.bridge_id,
        key_uid: created.key_uid,
    })
}

/// Replaces the configuration (`name` and `kind` stay as created; `enabled` is
/// not touched) while the stored row still carries `expected_updated_at_ms`, the
/// `updated_at_ms` of the copy the caller edited. `decisions` as for
/// [`create_bridge`], in the transaction of the change.
#[allow(clippy::too_many_arguments)]
pub fn update_bridge(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    config: &BridgeConfig,
    expected_updated_at_ms: i64,
    actor: Actor<'_>,
    decisions: &[(String, String)],
) -> Result<DbBusBridge, BridgeStoreError> {
    config.validate()?;
    let stored = get(pool, instance_id, org_id, bridge_id)?.ok_or(BridgeStoreError::NotFound)?;
    if stored.name != config.name || stored.kind != config.kind.as_str() {
        return Err(BridgeStoreError::Immutable);
    }
    // Unreadable stored routes would make every route look new: refuse.
    let held: Vec<model::BridgeRoute> = serde_json::from_str(&stored.routes_json)
        .map_err(|e| BridgeStoreError::Db(format!("the stored routes cannot be read: {e}")))?;
    let mut config = config.clone();
    stamp_new_routes(&mut config, &held, crate::bus::now_ms());
    let config = &config;
    let parts = config.to_json_parts()?;
    // Only a bridge that had no in route gets the topic here: for one that had
    // (and has lost its topic) it would make a fresh start of what has a
    // position.
    if !held
        .iter()
        .any(|route| route.direction == model::RouteDirection::In)
    {
        ensure_cursor_topic(pool, instance_id, org_id, bridge_id, config)?;
    }
    let change = BridgeConfigUpdate {
        environment: config.environment.clone(),
        endpoint_json: parts.endpoint_json,
        tls_json: parts.tls_json,
        auth_json: parts.auth_json,
        limits_json: parts.limits_json,
        routes_json: parts.routes_json,
    };
    Ok(repo::bus_bridge_update(
        pool,
        instance_id,
        org_id,
        bridge_id,
        expected_updated_at_ms,
        &change,
        actor.user_id,
        actor.node_id,
        decisions,
    )?)
}

/// Changes only `enabled`; whatever else was edited meanwhile is kept.
pub fn set_enabled(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    enabled: bool,
    actor: Actor<'_>,
) -> Result<DbBusBridge, BridgeStoreError> {
    Ok(repo::bus_bridge_set_enabled(
        pool,
        instance_id,
        org_id,
        bridge_id,
        enabled,
        actor.user_id,
        actor.node_id,
    )?)
}

/// Switches the key of the bridge on or off (audited as `key_enable` /
/// `key_disable`). `false` when the key already was in that state.
pub fn set_key_active(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    active: bool,
    actor: Actor<'_>,
) -> Result<bool, BridgeStoreError> {
    Ok(repo::bus_bridge_set_key_active(
        pool,
        instance_id,
        org_id,
        bridge_id,
        active,
        actor.user_id,
        actor.node_id,
    )?)
}

/// Deletes the bridge, its key, the key's rights and field-policy rules and the
/// secrets. A consumer holding a handle under the key re-checks its rights on
/// the next fetch: the ACL generation moves right after the commit.
pub fn delete_bridge(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    actor: Actor<'_>,
) -> Result<BridgeRemoval, BridgeStoreError> {
    let (deleted, _policies): (repo::BridgeDeleted, Vec<DbBusFieldPolicy>) =
        repo::bus_bridge_delete_with_key(
            pool,
            instance_id,
            org_id,
            bridge_id,
            actor.user_id,
            actor.node_id,
        )?
        .ok_or(BridgeStoreError::NotFound)?;
    Ok(BridgeRemoval {
        key_uid: deleted.bridge.key_uid,
        rights_removed: deleted.rights.len(),
        policies_removed: deleted.policies_removed,
        key_kept: deleted.key_kept,
    })
}

pub fn get(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<Option<DbBusBridge>, BridgeStoreError> {
    Ok(repo::bus_bridge_get(pool, instance_id, org_id, bridge_id)?)
}

pub fn list(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
) -> Result<Vec<DbBusBridge>, BridgeStoreError> {
    Ok(repo::bus_bridge_list(pool, instance_id, org_id)?)
}

/// Every bridge of an instance across its organisations (what the runtime of
/// this node reconciles against).
pub fn list_instance(
    pool: &DbPool,
    instance_id: &str,
) -> Result<Vec<DbBusBridge>, BridgeStoreError> {
    Ok(repo::bus_bridge_list_instance(pool, instance_id)?)
}

/// Every bridge of an organisation, across instances.
pub fn list_org(pool: &DbPool, org_id: &str) -> Result<Vec<DbBusBridge>, BridgeStoreError> {
    Ok(repo::bus_bridge_list_org(pool, org_id)?)
}

/// The name of a bridge of `(instance, org)` that has a route on `topic`, if
/// any: such a topic cannot be deleted. A bridge whose routes cannot be read
/// is skipped (it can run nothing), not allowed to block a delete.
pub fn bridge_using_topic(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
) -> Result<Option<String>, BridgeStoreError> {
    for bridge in repo::bus_bridge_list(pool, instance_id, org_id)? {
        let Ok(routes) = serde_json::from_str::<Vec<model::BridgeRoute>>(&bridge.routes_json)
        else {
            continue;
        };
        if routes.iter().any(|route| route.topic == topic) {
            return Ok(Some(bridge.name));
        }
    }
    Ok(None)
}

/// The bridge a key acts for, when the bridge is hosted on this node.
pub fn find_by_key_uid(
    pool: &DbPool,
    key_uid: &str,
) -> Result<Option<DbBusBridge>, BridgeStoreError> {
    Ok(repo::bus_bridge_find_by_key_uid(pool, key_uid)?)
}

/// Whether the key of a bridge can act now. The runtime maps the two errors to
/// separate states.
pub fn check_key(pool: &DbPool, key_uid: &str) -> Result<(), BridgeKeyError> {
    let key = repository::get_api_key_by_uid(pool, key_uid)
        .map_err(|e| BridgeKeyError::Unavailable(e.to_string()))?
        .ok_or(BridgeKeyError::Missing)?;
    if key.key_type != "general" || !key.key_verifier.starts_with(repo::NO_TOKEN_VERIFIER_PREFIX) {
        return Err(BridgeKeyError::NotABridgeKey);
    }
    if !key.is_active {
        return Err(BridgeKeyError::Disabled);
    }
    Ok(())
}

/// Whether `error` is the refusal to rotate or delete a bridge's key.
pub fn is_key_protected(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<BridgeRepoError>(),
        Some(BridgeRepoError::KeyProtected)
    )
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

/// Binds a stored or sealed value to the bridge and name it belongs to.
pub fn secret_context(instance_id: &str, org_id: &str, bridge_id: &str, name: &str) -> Vec<u8> {
    format!("bus-bridge-secret|{instance_id}|{org_id}|{bridge_id}|{name}").into_bytes()
}

/// Where an endpoint leads: its hosts with their ports, lowercased and sorted;
/// one that does not parse by its raw `hosts` and `port`. The bridge row and its
/// secrets reach another node one after the other, so each secret says the place
/// it was entered for, and only a connection to that place gets it: a password
/// must never follow an endpoint somebody redirected. A bridge that listens
/// sends its secrets nowhere, so its address may change.
pub fn place_of(kind: &str, endpoint: &serde_json::Map<String, serde_json::Value>) -> String {
    if model::listens(kind, endpoint) {
        return "listen".to_string();
    }
    match parse_hosts(endpoint) {
        Ok(hosts) => {
            let mut hosts: Vec<String> = hosts
                .into_iter()
                .map(|(host, port)| format!("{}:{port}", host.to_lowercase()))
                .collect();
            hosts.sort();
            hosts.join(",")
        }
        Err(_) => format!(
            "raw:{}:{}",
            endpoint.get("hosts").unwrap_or(&serde_json::Value::Null),
            endpoint.get("port").unwrap_or(&serde_json::Value::Null)
        ),
    }
}

/// [`place_of`] the endpoint of a stored bridge.
pub fn place(bridge: &DbBusBridge) -> String {
    match serde_json::from_str(&bridge.endpoint_json) {
        Ok(endpoint) => place_of(&bridge.kind, &endpoint),
        Err(_) => format!("raw:{}", bridge.endpoint_json),
    }
}

/// Migration `bridge_secret_place`: the secrets held so far were entered for the
/// place their bridge has now; a change of the place cleared them.
pub fn keep_secret_places(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "ALTER TABLE bus_bridge_secrets ADD COLUMN place TEXT NOT NULL DEFAULT '';",
    )?;
    let mut bridges = conn
        .prepare("SELECT instance_id, org_id, bridge_id, endpoint_json, kind FROM bus_bridges")?;
    let mut rows = bridges.query([])?;
    while let Some(row) = rows.next()? {
        let endpoint: String = row.get(3)?;
        conn.execute(
            "UPDATE bus_bridge_secrets SET place = ?4 \
             WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
            rusqlite::params![
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                place_of(&row.get::<_, String>(4)?, &serde_json::from_str(&endpoint)?),
            ],
        )?;
    }
    Ok(())
}

pub fn secret_set(
    pool: &DbPool,
    cipher: &SettingsCipher,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
    value: BridgeSecret,
    actor: Actor<'_>,
) -> Result<(), BridgeStoreError> {
    model::validate_secret_name(name)?;
    if value.expose().is_empty() {
        return Err(BridgeModelError("a secret cannot be empty".to_string()).into());
    }
    let encrypted = cipher
        .encrypt_bound(
            value.expose(),
            &secret_context(instance_id, org_id, bridge_id, name),
        )
        .map_err(BridgeStoreError::from)?;
    put(
        pool,
        instance_id,
        org_id,
        bridge_id,
        name,
        Some(encrypted),
        actor,
        "bus.bridge.secret_set",
        None,
    )
}

pub fn secret_clear(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
    actor: Actor<'_>,
) -> Result<(), BridgeStoreError> {
    secret_clear_because(pool, instance_id, org_id, bridge_id, name, actor, None)
}

/// `secret_clear` that records why (a stable token such as `hosts_changed`) in
/// the audit row it writes.
pub fn secret_clear_because(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
    actor: Actor<'_>,
    reason: Option<&str>,
) -> Result<(), BridgeStoreError> {
    model::validate_secret_name(name)?;
    put(
        pool,
        instance_id,
        org_id,
        bridge_id,
        name,
        None,
        actor,
        "bus.bridge.secret_clear",
        reason,
    )
}

#[allow(clippy::too_many_arguments)]
fn put(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
    encrypted_value: Option<String>,
    actor: Actor<'_>,
    audit_action: &str,
    reason: Option<&str>,
) -> Result<(), BridgeStoreError> {
    let bridge = get(pool, instance_id, org_id, bridge_id)?.ok_or(BridgeStoreError::NotFound)?;
    let secret = DbBusBridgeSecret {
        instance_id: instance_id.to_string(),
        org_id: org_id.to_string(),
        bridge_id: bridge_id.to_string(),
        name: name.to_string(),
        place: place(&bridge),
        encrypted_value,
        hlc: crate::sync::runtime::core_hlc_now(),
        updated_by: actor.user_id.map(str::to_string),
    };
    // The audit row commits with the secret; the repository stamps the version
    // above any held one, so a local write is never "stale".
    let audit = LocalSecretAudit {
        action: audit_action,
        actor_user_id: actor.user_id,
        node_id: actor.node_id,
        reason,
    };
    match repo::bus_bridge_secret_put_local(pool, &secret, &audit)? {
        SecretPut::Written => Ok(()),
        SecretPut::NotFound => Err(BridgeStoreError::NotFound),
        SecretPut::Stale => Err(BridgeStoreError::Changed),
    }
}

/// Which secrets of `bridge`, as the caller read it, are set, when and by whom.
/// Never a value.
pub fn secret_meta(
    pool: &DbPool,
    bridge: &DbBusBridge,
) -> Result<Vec<SecretMeta>, BridgeStoreError> {
    let place = place(bridge);
    Ok(
        repo::bus_bridge_secret_list(pool, &bridge.instance_id, &bridge.org_id, &bridge.bridge_id)?
            .into_iter()
            .filter(|s| s.encrypted_value.is_some() && s.place == place)
            .map(|s| SecretMeta {
                name: s.name,
                set_at_ms: s.hlc.wall_time_ms,
                set_by: s.updated_by,
            })
            .collect(),
    )
}

/// A digest of the secrets of a bridge that changes whenever one of them is
/// written, cleared or replaced: over the name, the full hybrid timestamp
/// (wall, logical, node) and the sealed value. The supervisor restarts a
/// bridge when it changes. A read error is an error, never an empty digest.
pub fn secret_signature(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<String, BridgeStoreError> {
    use sha2::{Digest, Sha256};
    let mut rows = repo::bus_bridge_secret_list(pool, instance_id, org_id, bridge_id)?;
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    let mut hash = Sha256::new();
    for row in rows {
        hash.update(row.name.as_bytes());
        hash.update([0]);
        hash.update(row.hlc.wall_time_ms.to_be_bytes());
        hash.update(row.hlc.logical.to_be_bytes());
        hash.update(row.hlc.node_id.as_bytes());
        hash.update([0]);
        hash.update(row.encrypted_value.as_deref().unwrap_or("").as_bytes());
        hash.update([0xff]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn held(
    pool: &DbPool,
    bridge: &DbBusBridge,
    name: &str,
) -> Result<Option<DbBusBridgeSecret>, BridgeStoreError> {
    let (instance_id, org_id) = (&bridge.instance_id, &bridge.org_id);
    Ok(repo::bus_bridge_secret_get(
        pool,
        instance_id,
        org_id,
        &bridge.bridge_id,
        name,
    )?)
}

/// Whether this node knows the secret for the place of `bridge`, or that it was
/// cleared. One set on another node is not here until the secrets sync brings it
/// (it travels apart from the replicated bridge row); a cleared one keeps its
/// tombstone.
pub(crate) fn secret_known(
    pool: &DbPool,
    bridge: &DbBusBridge,
    name: &str,
) -> Result<bool, BridgeStoreError> {
    Ok(held(pool, bridge, name)?
        .is_some_and(|s| s.encrypted_value.is_none() || s.place == place(bridge)))
}

/// The value of a secret, for the driver that is about to connect to the place
/// of `bridge`: the row it takes the address from. Not for anything that answers
/// a user.
pub(crate) fn secret_get(
    pool: &DbPool,
    cipher: &SettingsCipher,
    bridge: &DbBusBridge,
    name: &str,
) -> Result<Option<BridgeSecret>, BridgeStoreError> {
    let Some(row) = held(pool, bridge, name)?.filter(|s| s.place == place(bridge)) else {
        return Ok(None);
    };
    let Some(encrypted) = row.encrypted_value else {
        return Ok(None);
    };
    let opened = cipher
        .decrypt_bound(
            &encrypted,
            &secret_context(&row.instance_id, &row.org_id, &row.bridge_id, name),
        )
        .map_err(BridgeStoreError::from)?;
    if !opened.bound {
        return Err(BridgeStoreError::Db(
            "bridge secret is not bound to its row".to_string(),
        ));
    }
    Ok(Some(BridgeSecret::new(opened.value)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::model::{BridgeKind, BridgeRoute, RouteDirection};
    use crate::bus::topics;
    use serde_json::json;
    use tentaflow_protocol::environment::NodeEnvironment;

    const INSTANCE: &str = "tentabus-00000001";
    const ORG: &str = "org-default";

    const SECRET: &str = "hunter2-very-secret-value";

    fn db() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).expect("db")
    }

    fn cipher() -> SettingsCipher {
        SettingsCipher::new(&[7u8; 32])
    }

    fn config(name: &str) -> BridgeConfig {
        BridgeConfig {
            name: name.to_string(),
            kind: BridgeKind::Mqtt,
            environment: "dev".to_string(),
            endpoint: json!({"hosts": ["broker.example"]})
                .as_object()
                .unwrap()
                .clone(),
            tls: Default::default(),
            auth: json!({"mechanism": "plain", "username": "svc"})
                .as_object()
                .unwrap()
                .clone(),
            limits: None,
            routes: vec![BridgeRoute {
                route_id: uuid::Uuid::new_v4().to_string(),
                direction: RouteDirection::Out,
                topic: "orders.created".to_string(),
                enabled: true,
                external: serde_json::Value::Null,
                mapping: serde_json::Value::Null,
                loop_guard: serde_json::Value::Null,
                on_reject: serde_json::Value::Null,
                created_at_ms: None,
            }],
        }
    }

    fn actor() -> Actor<'static> {
        Actor {
            user_id: Some("admin-1"),
            node_id: Some("node-a"),
        }
    }

    fn topic(db: &DbPool, instance: &str, name: &str) {
        topics::create_topic(
            db,
            instance,
            ORG,
            name,
            topics::TopicOptions::default(),
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("topic");
    }

    fn grant(db: &DbPool, instance: &str, topic_name: &str, key: &str, action: &str) {
        repository::resource_permissions::set_with_action(
            db,
            "topic",
            &crate::services::bus_authorizer::topic_acl_resource_id(instance, ORG, topic_name),
            "api_key",
            key,
            action,
            "allow",
        )
        .expect("grant");
    }

    fn rule(db: &DbPool, instance: &str, topic_name: &str, key: &str) {
        crate::bus::field_policies::set_policy(
            db,
            instance,
            ORG,
            topic_name,
            "api_key",
            key,
            crate::bus::field_policies::Direction::Read,
            &["id".to_string()].into_iter().collect(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            crate::bus::field_policies::BusFieldPolicyExpect::Any,
        )
        .expect("rule");
    }

    fn row(db: &DbPool, created: &BridgeCreated) -> DbBusBridge {
        get(db, INSTANCE, ORG, &created.bridge_id).unwrap().unwrap()
    }

    fn count(db: &DbPool, sql: &str) -> i64 {
        db.read().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// A token of every shape is refused for a bridge key; so is the
    /// placeholder itself when handed over as a verifier.
    #[test]
    fn a_bridge_key_can_never_get_a_token_and_no_token_matches_it() {
        let db = db();
        let cipher = cipher();
        let created =
            create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor(), &[]).unwrap();
        let key = repository::get_api_key_by_uid(&db, &created.key_uid)
            .unwrap()
            .unwrap();
        let pepper = repository::get_or_create_api_key_pepper(&db, &cipher).unwrap();

        let hex64 = "ab".repeat(32);
        let tokens = [
            String::new(),
            key.key_verifier.clone(),
            hex64.clone(),
            format!("sk-{hex64}"),
            format!("sk-{}-{hex64}", "0".repeat(16)),
            hex::encode(key.key_verifier.as_bytes()),
            "no-token:".to_string(),
        ];
        for token in &tokens {
            let found = crate::api::dashboard::auth::verify_api_key_any_pepper(
                &db, &cipher, token, &pepper,
            )
            .unwrap();
            assert!(found.is_none(), "token {token:?} must not authenticate");
        }
        // The verifier column itself: not a verifier shape, never compared.
        for verifier in [
            key.key_verifier.as_str(),
            "",
            "no-token:",
            &hex64,
            &"0".repeat(64),
        ] {
            assert!(
                repository::verify_api_key(&db, verifier).unwrap().is_none(),
                "{verifier:?}"
            );
        }
        // Even a stored 64-hex lookalike of the placeholder cannot be compared.
        assert!(!repo::is_token_verifier(&key.key_verifier));

        // Rotation is refused at the repository.
        let err = repository::rotate_api_key(&db, &created.key_uid, &hex64, "sk-...x").unwrap_err();
        assert!(is_key_protected(&err));
        let after = repository::get_api_key_by_uid(&db, &created.key_uid)
            .unwrap()
            .unwrap();
        assert_eq!(after.key_verifier, key.key_verifier);
        // Deleting the key alone is refused, deactivating is not.
        let err = repository::delete_api_key_by_uid(&db, &created.key_uid).unwrap_err();
        assert!(is_key_protected(&err));
        assert!(repository::set_api_key_active(&db, &created.key_uid, false).unwrap());
        assert_eq!(
            check_key(&db, &created.key_uid),
            Err(BridgeKeyError::Disabled)
        );
        assert_eq!(check_key(&db, "nope"), Err(BridgeKeyError::Missing));
        let ordinary =
            repository::create_api_key(&db, &hex64, "sk-...x", "ordinary", "general", None, 60)
                .unwrap()
                .1;
        assert_eq!(
            check_key(&db, &ordinary),
            Err(BridgeKeyError::NotABridgeKey)
        );
        // An ordinary key rotates and deletes as before.
        assert!(repository::rotate_api_key(&db, &ordinary, &"cd".repeat(32), "sk-...y").unwrap());
        assert_eq!(
            repository::delete_api_key_by_uid(&db, &ordinary).unwrap().0,
            1
        );
    }

    #[test]
    fn deleting_the_bridge_removes_key_rights_rules_and_secrets_and_nothing_else() {
        let db = db();
        let other_instance = "tentabus-00000002";
        topic(&db, INSTANCE, "orders.created");
        topic(&db, INSTANCE, "orders.paid");
        topic(&db, other_instance, "audit.log");
        let created =
            create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor(), &[]).unwrap();
        let bystander = create_bridge(&db, INSTANCE, ORG, &config("other"), actor(), &[]).unwrap();
        for (inst, t) in [
            (INSTANCE, "orders.created"),
            (INSTANCE, "orders.paid"),
            (other_instance, "audit.log"),
        ] {
            grant(&db, inst, t, &created.key_uid, "read");
            rule(&db, inst, t, &created.key_uid);
        }
        grant(&db, INSTANCE, "orders.created", &bystander.key_uid, "read");
        rule(&db, INSTANCE, "orders.created", &bystander.key_uid);
        secret_set(
            &db,
            &cipher(),
            INSTANCE,
            ORG,
            &created.bridge_id,
            "password",
            BridgeSecret::new(SECRET.to_string()),
            actor(),
        )
        .unwrap();
        secret_set(
            &db,
            &cipher(),
            INSTANCE,
            ORG,
            &bystander.bridge_id,
            "password",
            BridgeSecret::new("other-secret".to_string()),
            actor(),
        )
        .unwrap();

        let was = row(&db, &created);
        let generation_before = crate::services::bus_authorizer::acl_generation();
        let removed = delete_bridge(&db, INSTANCE, ORG, &created.bridge_id, actor()).unwrap();
        assert_eq!(removed.rights_removed, 3);
        assert_eq!(removed.policies_removed, 3);
        assert!(crate::services::bus_authorizer::acl_generation() > generation_before);

        assert!(get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .is_none());
        assert!(repository::get_api_key_by_uid(&db, &created.key_uid)
            .unwrap()
            .is_none());
        assert!(repository::resource_permissions::list_for_subject(
            &db,
            "api_key",
            &created.key_uid
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM bus_field_policies WHERE subject_id = '{}'",
                    created.key_uid
                )
            ),
            0
        );
        assert!(secret_meta(&db, &was).unwrap().is_empty());
        // The bystander keeps everything.
        assert!(get(&db, INSTANCE, ORG, &bystander.bridge_id)
            .unwrap()
            .is_some());
        assert_eq!(
            repository::resource_permissions::list_for_subject(&db, "api_key", &bystander.key_uid)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM bus_field_policies WHERE subject_id = '{}'",
                    bystander.key_uid
                )
            ),
            1
        );
        let kept = secret_meta(&db, &row(&db, &bystander)).unwrap();
        assert_eq!(kept.len(), 1);
        // Tombstones were captured for the rights and the rules.
        assert_eq!(count(&db, "SELECT COUNT(*) FROM __tentaflow_core_sync_captures WHERE resource_type = 'core.resource_permission' AND action = 'delete'"), 3);
        let audit: String = db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 'bus.bridge.delete'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let acl_id =
            crate::services::bus_authorizer::topic_acl_resource_id(INSTANCE, ORG, "orders.created");
        let details: serde_json::Value = serde_json::from_str(&audit).unwrap();
        let rights: Vec<&str> = details["rights_removed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(
            rights.contains(&format!("topic:{acl_id}:read").as_str()),
            "{audit}"
        );
        assert_eq!(details["policies_removed"], 3, "{audit}");
        assert!(matches!(
            delete_bridge(&db, INSTANCE, ORG, &created.bridge_id, actor()),
            Err(BridgeStoreError::NotFound)
        ));
    }

    /// A password set before the place was kept goes on working after the update.
    #[test]
    fn a_password_from_before_the_place_was_kept_stays_with_its_bridge() {
        let (db, cipher) = (db(), cipher());
        let bridge = create_bridge(&db, INSTANCE, ORG, &config("a"), actor(), &[]).unwrap();
        secret_set(
            &db,
            &cipher,
            INSTANCE,
            ORG,
            &bridge.bridge_id,
            "password",
            BridgeSecret::new(SECRET.to_string()),
            actor(),
        )
        .unwrap();
        {
            let conn = db.write().unwrap();
            conn.execute_batch("ALTER TABLE bus_bridge_secrets DROP COLUMN place;")
                .unwrap();
            keep_secret_places(&conn).unwrap();
        }
        let bridge = row(&db, &bridge);
        let kept = secret_get(&db, &cipher, &bridge, "password").unwrap();
        assert_eq!(kept.unwrap().expose(), SECRET);
    }

    #[test]
    fn secrets_are_write_only_bound_to_their_row_and_cleared_by_tombstone() {
        let db = db();
        let cipher = cipher();
        let a = create_bridge(&db, INSTANCE, ORG, &config("a"), actor(), &[]).unwrap();
        let b = create_bridge(&db, INSTANCE, ORG, &config("b"), actor(), &[]).unwrap();
        let (a, b) = (row(&db, &a), row(&db, &b));
        secret_set(
            &db,
            &cipher,
            INSTANCE,
            ORG,
            &a.bridge_id,
            "password",
            BridgeSecret::new(SECRET.to_string()),
            actor(),
        )
        .unwrap();
        let meta = secret_meta(&db, &a).unwrap();
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].name, "password");
        assert_eq!(meta[0].set_by.as_deref(), Some("admin-1"));
        assert!(!format!("{meta:?}").contains(SECRET));
        assert_eq!(
            secret_get(&db, &cipher, &a, "password")
                .unwrap()
                .unwrap()
                .expose(),
            SECRET
        );
        // The row on disk is ciphertext, and a row moved to another bridge or
        // name does not open.
        let row = repo::bus_bridge_secret_get(&db, INSTANCE, ORG, &a.bridge_id, "password")
            .unwrap()
            .unwrap();
        assert!(!row.encrypted_value.clone().unwrap().contains(SECRET));
        assert!(!format!("{row:?}").contains("ciphertext"));
        for (bridge, name) in [(&b, "password"), (&a, "sasl_password")] {
            let moved = DbBusBridgeSecret {
                bridge_id: bridge.bridge_id.clone(),
                name: name.to_string(),
                hlc: crate::sync::runtime::core_hlc_now(),
                ..row.clone()
            };
            assert_eq!(
                repo::bus_bridge_secret_put(&db, &moved).unwrap(),
                SecretPut::Written
            );
            assert!(secret_get(&db, &cipher, bridge, name).is_err());
        }
        assert!(secret_set(
            &db,
            &cipher,
            INSTANCE,
            ORG,
            &a.bridge_id,
            "passwrod",
            BridgeSecret::new("x".to_string()),
            actor()
        )
        .is_err());
        assert!(matches!(
            secret_set(
                &db,
                &cipher,
                INSTANCE,
                ORG,
                "missing",
                "password",
                BridgeSecret::new("x".to_string()),
                actor()
            ),
            Err(BridgeStoreError::NotFound)
        ));
        secret_clear(&db, INSTANCE, ORG, &a.bridge_id, "password", actor()).unwrap();
        // Only the `sasl_password` row planted above is left.
        let left: Vec<_> = secret_meta(&db, &a)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(left, ["sasl_password"]);
        assert!(secret_get(&db, &cipher, &a, "password").unwrap().is_none());
        // An older set does not resurrect a cleared secret.
        let stale = DbBusBridgeSecret {
            hlc: crate::sync::ledger::HybridLogicalTimestamp {
                wall_time_ms: 1,
                logical: 0,
                node_id: "n".to_string(),
            },
            ..row
        };
        assert_eq!(
            repo::bus_bridge_secret_put(&db, &stale).unwrap(),
            SecretPut::Stale
        );
    }

    /// The whole lifecycle with a recognisable secret: nothing the ledger
    /// would carry and nothing in the audit log contains it.
    #[test]
    fn a_secret_never_appears_in_a_ledger_payload_or_the_audit_log() {
        let db = db();
        let cipher = cipher();
        let created =
            create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor(), &[]).unwrap();
        secret_set(
            &db,
            &cipher,
            INSTANCE,
            ORG,
            &created.bridge_id,
            "password",
            BridgeSecret::new(SECRET.to_string()),
            actor(),
        )
        .unwrap();
        let first_ms = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap()
            .updated_at_ms;
        update_bridge(
            &db,
            INSTANCE,
            ORG,
            &created.bridge_id,
            &config("plant-mqtt"),
            first_ms,
            actor(),
            &[],
        )
        .unwrap();
        let row = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap();
        let mut haystack = String::new();
        for action in [
            crate::sync::runtime::SqlWriteAction::Insert,
            crate::sync::runtime::SqlWriteAction::Update,
            crate::sync::runtime::SqlWriteAction::Delete,
        ] {
            let capture = repo::bus_bridge_write_capture(&row, action).unwrap();
            haystack.push_str(&format!("{capture:?}"));
        }
        {
            let conn = db.read().unwrap();
            let mut stmt = conn
                .prepare("SELECT changed_fields_blob FROM __tentaflow_core_sync_captures")
                .unwrap();
            for blob in stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)).unwrap() {
                haystack.push_str(&String::from_utf8_lossy(&blob.unwrap()));
            }
            let mut stmt = conn
                .prepare("SELECT COALESCE(details,'') || COALESCE(resource,'') FROM audit_log")
                .unwrap();
            for line in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
                haystack.push_str(&line.unwrap());
            }
        }
        assert!(!haystack.is_empty());
        assert!(!haystack.contains(SECRET));
        assert!(
            haystack.contains("secret=password"),
            "the name is audited, never the value"
        );
    }
}
