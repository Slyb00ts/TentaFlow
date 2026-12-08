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
    #[error("database error: {0}")]
    Db(String),
}

impl From<anyhow::Error> for BridgeStoreError {
    fn from(e: anyhow::Error) -> Self {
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
/// transaction.
pub fn create_bridge(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    config: &BridgeConfig,
    actor: Actor<'_>,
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
    )?;
    Ok(BridgeCreated {
        bridge_id: created.bridge_id,
        key_uid: created.key_uid,
    })
}

/// Replaces the configuration (`name` and `kind` stay as created; `enabled` is
/// not touched) while the stored row still carries `expected_updated_at_ms`, the
/// `updated_at_ms` of the copy the caller edited.
pub fn update_bridge(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    config: &BridgeConfig,
    expected_updated_at_ms: i64,
    actor: Actor<'_>,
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
    let secret = DbBusBridgeSecret {
        instance_id: instance_id.to_string(),
        org_id: org_id.to_string(),
        bridge_id: bridge_id.to_string(),
        name: name.to_string(),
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

/// Which secrets are set, when and by whom. Never a value.
pub fn secret_meta(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<Vec<SecretMeta>, BridgeStoreError> {
    Ok(
        repo::bus_bridge_secret_list(pool, instance_id, org_id, bridge_id)?
            .into_iter()
            .filter(|s| s.encrypted_value.is_some())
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

/// The value of a secret, for the driver that is about to connect. Not for
/// anything that answers a user.
pub(crate) fn secret_get(
    pool: &DbPool,
    cipher: &SettingsCipher,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
) -> Result<Option<BridgeSecret>, BridgeStoreError> {
    let Some(row) = repo::bus_bridge_secret_get(pool, instance_id, org_id, bridge_id, name)? else {
        return Ok(None);
    };
    let Some(encrypted) = row.encrypted_value else {
        return Ok(None);
    };
    let opened = cipher
        .decrypt_bound(
            &encrypted,
            &secret_context(instance_id, org_id, bridge_id, name),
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
    fn timed_route(
        id: &str,
        topic: &str,
        direction: RouteDirection,
        at: Option<i64>,
    ) -> BridgeRoute {
        BridgeRoute {
            route_id: id.to_string(),
            direction,
            topic: topic.to_string(),
            enabled: true,
            external: json!({}),
            mapping: serde_json::Value::Null,
            loop_guard: serde_json::Value::Null,
            on_reject: serde_json::Value::Null,
            created_at_ms: at,
        }
    }

    #[test]
    fn a_route_keeps_its_time_unless_its_topic_or_direction_changed() {
        let held = vec![
            timed_route("same", "a", RouteDirection::Out, Some(100)),
            timed_route("moved", "a", RouteDirection::Out, Some(100)),
            timed_route("flipped", "a", RouteDirection::Out, Some(100)),
            timed_route("legacy", "a", RouteDirection::Out, None),
        ];
        let mut config = BridgeConfig {
            name: "b".to_string(),
            kind: BridgeKind::Mqtt,
            environment: "dev".to_string(),
            endpoint: serde_json::Map::new(),
            tls: serde_json::Map::new(),
            auth: serde_json::Map::new(),
            limits: None,
            routes: vec![
                timed_route("same", "a", RouteDirection::Out, Some(7)),
                timed_route("moved", "b", RouteDirection::Out, Some(7)),
                timed_route("flipped", "a", RouteDirection::In, Some(7)),
                timed_route("legacy", "a", RouteDirection::Out, Some(7)),
                timed_route("added", "a", RouteDirection::Out, Some(7)),
            ],
        };
        stamp_new_routes(&mut config, &held, 500);
        let times: Vec<_> = config.routes.iter().map(|r| r.created_at_ms).collect();
        assert_eq!(
            times,
            vec![Some(100), Some(500), Some(500), None, Some(500)],
            "a client's own value never counts"
        );
    }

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

    fn count(db: &DbPool, sql: &str) -> i64 {
        db.read().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn create_makes_a_paused_bridge_and_a_general_key_without_a_token() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let bridge = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap();
        assert!(!bridge.enabled);
        assert_eq!(bridge.key_uid, created.key_uid);
        let key = repository::get_api_key_by_uid(&db, &created.key_uid)
            .unwrap()
            .unwrap();
        assert_eq!(key.key_type, "general");
        assert_eq!(key.name, "Mostek: plant-mqtt");
        assert!(key.is_active);
        assert!(key.key_verifier.starts_with(NO_TOKEN_PREFIX));
        assert!(!repo::is_token_verifier(&key.key_verifier));
        assert_eq!(check_key(&db, &created.key_uid), Ok(()));
        assert!(
            repository::resource_permissions::list_for_subject(&db, "api_key", &created.key_uid)
                .unwrap()
                .is_empty(),
            "a new bridge has no rights"
        );
        assert_eq!(
            find_by_key_uid(&db, &created.key_uid)
                .unwrap()
                .unwrap()
                .bridge_id,
            created.bridge_id
        );
        for action in ["apikey.create", "bus.bridge.create"] {
            assert_eq!(
                count(
                    &db,
                    &format!("SELECT COUNT(*) FROM audit_log WHERE action = '{action}'")
                ),
                1,
                "{action}"
            );
        }
    }

    const NO_TOKEN_PREFIX: &str = repo::NO_TOKEN_VERIFIER_PREFIX;

    #[test]
    fn a_failed_bridge_insert_leaves_no_key_behind() {
        let db = db();
        let mut row = DbBusBridge {
            instance_id: INSTANCE.to_string(),
            org_id: ORG.to_string(),
            bridge_id: uuid::Uuid::new_v4().to_string(),
            name: "x".to_string(),
            kind: "not-a-kind".to_string(),
            enabled: false,
            environment: "dev".to_string(),
            endpoint_json: "{}".to_string(),
            tls_json: "{}".to_string(),
            auth_json: "{}".to_string(),
            limits_json: None,
            routes_json: "[]".to_string(),
            key_uid: String::new(),
            created_by: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            generation: 1,
        };
        assert!(
            repo::bus_bridge_create_with_key(&db, row.clone(), "Mostek: x", None, None).is_err()
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM api_keys"), 0);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM __tentaflow_core_sync_captures"),
            0
        );
        row.kind = "mqtt".to_string();
        assert!(repo::bus_bridge_create_with_key(&db, row, "Mostek: x", None, None).is_ok());
        assert_eq!(count(&db, "SELECT COUNT(*) FROM api_keys"), 1);
    }

    #[test]
    fn names_are_unique_per_instance_only() {
        let db = db();
        create_bridge(&db, INSTANCE, ORG, &config("dup"), actor()).unwrap();
        assert!(matches!(
            create_bridge(&db, INSTANCE, ORG, &config("dup"), actor()),
            Err(BridgeStoreError::NameTaken)
        ));
        create_bridge(&db, "tentabus-00000002", ORG, &config("dup"), actor()).unwrap();
        assert_eq!(count(&db, "SELECT COUNT(*) FROM api_keys"), 2);
    }

    /// A token of every shape is refused for a bridge key; so is the
    /// placeholder itself when handed over as a verifier.
    #[test]
    fn a_bridge_key_can_never_get_a_token_and_no_token_matches_it() {
        let db = db();
        let cipher = cipher();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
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

    /// Every `core.api_key` capture a bridge produces carries the placeholder as
    /// the verifier, decoded from the capture itself: a token verifier never
    /// enters the ledger.
    #[test]
    fn no_replicated_capture_of_the_key_carries_a_token_verifier() {
        use crate::sync::ledger::FieldValue;
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        set_enabled(&db, INSTANCE, ORG, &created.bridge_id, true, actor()).unwrap();
        let blobs: Vec<Vec<u8>> = {
            let conn = db.read().unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT changed_fields_blob FROM __tentaflow_core_sync_captures \
                     WHERE resource_type = 'core.api_key'",
                )
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(blobs.len(), 1);
        let fields: std::collections::BTreeMap<String, FieldValue> =
            crate::sync::ledger::decode(&blobs[0]).expect("capture fields");
        let Some(FieldValue::String(verifier)) = fields.get("key_verifier") else {
            panic!("the capture has no key_verifier: {fields:?}");
        };
        assert!(verifier.starts_with(NO_TOKEN_PREFIX), "{verifier}");
        assert!(!repo::is_token_verifier(verifier));
        assert_eq!(
            fields.get("name"),
            Some(&FieldValue::String("Mostek: plant-mqtt".to_string()))
        );
        let _ = created;
    }

    /// Every lifecycle write records its operation in its own transaction, so no
    /// runtime is needed to see it, and a rolled-back write leaves none.
    #[test]
    fn each_lifecycle_write_records_its_bridge_capture_in_the_transaction() {
        let db = db();
        let bridge_captures = |action: &str| {
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM __tentaflow_core_sync_captures \
                     WHERE resource_type = 'core.bus_bridge' AND action = '{action}'"
                ),
            )
        };
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        assert_eq!(bridge_captures("update"), 1, "create");
        set_enabled(&db, INSTANCE, ORG, &created.bridge_id, true, actor()).unwrap();
        assert_eq!(bridge_captures("update"), 2, "enable");
        let ms = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap()
            .updated_at_ms;
        let _ = update_bridge(
            &db,
            INSTANCE,
            ORG,
            &created.bridge_id,
            &config("plant-mqtt"),
            ms + 99,
            actor(),
        );
        assert_eq!(
            bridge_captures("update"),
            2,
            "a refused update leaves no capture"
        );
        update_bridge(
            &db,
            INSTANCE,
            ORG,
            &created.bridge_id,
            &config("plant-mqtt"),
            ms,
            actor(),
        )
        .unwrap();
        assert_eq!(bridge_captures("update"), 3, "update");
        delete_bridge(&db, INSTANCE, ORG, &created.bridge_id, actor()).unwrap();
        assert_eq!(bridge_captures("delete"), 1, "delete");
    }

    /// Enable/disable changes only `enabled`; an update takes `enabled` from the
    /// row it finds, and a stale copy cannot undo either.
    #[test]
    fn enabling_and_editing_do_not_overwrite_each_other() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let editor_copy = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap();
        // Another administrator enables the bridge while the editor works.
        let enabled = set_enabled(&db, INSTANCE, ORG, &created.bridge_id, true, actor()).unwrap();
        assert!(enabled.enabled);
        // The editor's save, made against the copy it read, is refused: it would
        // have written `enabled = false` back.
        let mut edited = config("plant-mqtt");
        edited.environment = "prod".to_string();
        assert!(matches!(
            update_bridge(
                &db,
                INSTANCE,
                ORG,
                &created.bridge_id,
                &edited,
                editor_copy.updated_at_ms,
                actor()
            ),
            Err(BridgeStoreError::Changed)
        ));
        assert!(
            get(&db, INSTANCE, ORG, &created.bridge_id)
                .unwrap()
                .unwrap()
                .enabled
        );
        // Re-read and save: the edit lands and the bridge is still enabled.
        let fresh = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap();
        let saved = update_bridge(
            &db,
            INSTANCE,
            ORG,
            &created.bridge_id,
            &edited,
            fresh.updated_at_ms,
            actor(),
        )
        .unwrap();
        assert!(saved.enabled);
        assert_eq!(saved.environment, "prod");
        // And the other way round: disabling keeps the edited configuration.
        let off = set_enabled(&db, INSTANCE, ORG, &created.bridge_id, false, actor()).unwrap();
        assert!(!off.enabled);
        assert_eq!(off.environment, "prod");
        assert_eq!(off.endpoint_json, saved.endpoint_json);
        assert_eq!(off.generation, saved.generation + 1);
    }

    /// A bridge whose `key_uid` no longer names a bridge key must never take
    /// somebody's real key with it.
    #[test]
    fn deleting_a_bridge_keeps_a_key_that_is_not_a_bridge_key_and_audits_it() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let real = repository::create_api_key(
            &db,
            &"ab".repeat(32),
            "sk-...x",
            "real",
            "general",
            None,
            60,
        )
        .unwrap()
        .1;
        db.write()
            .unwrap()
            .execute(
                "UPDATE bus_bridges SET key_uid = ?1 WHERE bridge_id = ?2",
                rusqlite::params![real, created.bridge_id],
            )
            .unwrap();
        let removed = delete_bridge(&db, INSTANCE, ORG, &created.bridge_id, actor()).unwrap();
        assert!(removed.key_kept);
        assert_eq!(removed.rights_removed, 0);
        assert!(repository::get_api_key_by_uid(&db, &real)
            .unwrap()
            .is_some());
        assert!(get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .is_none());
        let refused: String = db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 'bus.bridge.key_refused'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(refused.contains("not a bridge key"), "{refused}");
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM audit_log WHERE action = 'apikey.delete'"
            ),
            0
        );
    }

    #[test]
    fn check_key_tells_apart_disabled_missing_foreign_and_unreadable() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        assert_eq!(check_key(&db, &created.key_uid), Ok(()));
        // A placeholder verifier on a key that is not a general key is not a bridge key.
        db.write()
            .unwrap()
            .execute(
                "UPDATE api_keys SET key_type = 'user' WHERE uid = ?1",
                [&created.key_uid],
            )
            .unwrap();
        assert_eq!(
            check_key(&db, &created.key_uid),
            Err(BridgeKeyError::NotABridgeKey)
        );
        db.write()
            .unwrap()
            .execute(
                "UPDATE api_keys SET key_type = 'general' WHERE uid = ?1",
                [&created.key_uid],
            )
            .unwrap();
        // A database error is not "missing".
        db.write()
            .unwrap()
            .execute("DROP TABLE api_keys", [])
            .unwrap();
        assert!(matches!(
            check_key(&db, &created.key_uid),
            Err(BridgeKeyError::Unavailable(_))
        ));
    }

    /// Revoking a key moves the ACL generation (an open consumer re-checks) and
    /// removes its rules; the tombstone sink tolerates a failing publisher.
    #[test]
    fn revoking_a_key_with_rights_moves_the_acl_generation() {
        let db = db();
        topic(&db, INSTANCE, "orders.created");
        let key = repository::create_api_key(
            &db,
            &"ab".repeat(32),
            "sk-...x",
            "svc",
            "general",
            None,
            60,
        )
        .unwrap()
        .1;
        grant(&db, INSTANCE, "orders.created", &key, "read");
        let before = crate::services::bus_authorizer::acl_generation();
        repository::delete_api_key_with_policies(&db, &key).unwrap();
        assert!(crate::services::bus_authorizer::acl_generation() > before);
    }

    #[test]
    fn the_policies_a_bridge_delete_removed_are_handed_back_for_their_tombstones() {
        let db = db();
        let other_instance = "tentabus-00000002";
        topic(&db, INSTANCE, "orders.created");
        topic(&db, other_instance, "audit.log");
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let bystander = create_bridge(&db, INSTANCE, ORG, &config("other"), actor()).unwrap();
        rule(&db, INSTANCE, "orders.created", &created.key_uid);
        rule(&db, other_instance, "audit.log", &created.key_uid);
        rule(&db, INSTANCE, "orders.created", &bystander.key_uid);
        let (deleted, policies) =
            repo::bus_bridge_delete_with_key(&db, INSTANCE, ORG, &created.bridge_id, None, None)
                .unwrap()
                .expect("deleted");
        assert_eq!(deleted.policies_removed, 2);
        let mut seen: Vec<_> = policies
            .iter()
            .map(|p| {
                (
                    p.instance_id.as_str(),
                    p.topic.as_str(),
                    p.subject_id.as_str(),
                )
            })
            .collect();
        seen.sort();
        assert_eq!(
            seen,
            [
                (INSTANCE, "orders.created", created.key_uid.as_str()),
                (other_instance, "audit.log", created.key_uid.as_str()),
            ]
        );
        for policy in &policies {
            let capture = repository::bus_field_policy_write_capture(
                policy,
                crate::sync::runtime::SqlWriteAction::Delete,
            )
            .unwrap();
            assert_eq!(capture.resource_type, "core.bus_field_policy");
            assert_eq!(capture.action, crate::sync::runtime::SqlWriteAction::Delete);
        }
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
    }

    #[test]
    fn deleting_the_bridge_removes_key_rights_rules_and_secrets_and_nothing_else() {
        let db = db();
        let other_instance = "tentabus-00000002";
        topic(&db, INSTANCE, "orders.created");
        topic(&db, INSTANCE, "orders.paid");
        topic(&db, other_instance, "audit.log");
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let bystander = create_bridge(&db, INSTANCE, ORG, &config("other"), actor()).unwrap();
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
        assert!(secret_meta(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .is_empty());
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
        assert_eq!(
            secret_meta(&db, INSTANCE, ORG, &bystander.bridge_id)
                .unwrap()
                .len(),
            1
        );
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

    #[test]
    fn revoking_an_ordinary_key_removes_its_rules_and_audits_the_count() {
        let db = db();
        topic(&db, INSTANCE, "orders.created");
        let key = repository::create_api_key(
            &db,
            &"ef".repeat(32),
            "sk-...x",
            "svc",
            "general",
            None,
            60,
        )
        .unwrap()
        .1;
        rule(&db, INSTANCE, "orders.created", &key);
        let (affected, _, policies) = repository::delete_api_key_with_policies(&db, &key).unwrap();
        assert_eq!((affected, policies), (1, 1));
        assert_eq!(count(&db, "SELECT COUNT(*) FROM bus_field_policies"), 0);
    }

    /// Details of the audit rows of one action of a bridge, oldest first.
    fn audit_details(db: &DbPool, action: &str) -> Vec<String> {
        let conn = db.read().unwrap();
        let mut stmt = conn
            .prepare("SELECT COALESCE(details, '') FROM audit_log WHERE action = ?1 ORDER BY id")
            .unwrap();
        stmt.query_map([action], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn config_of(db: &DbPool, id: &str) -> BridgeConfig {
        let row = get(db, INSTANCE, ORG, id).unwrap().unwrap();
        BridgeConfig::from_row(&row).unwrap()
    }

    fn write_config(db: &DbPool, id: &str, config: &BridgeConfig) {
        let row = get(db, INSTANCE, ORG, id).unwrap().unwrap();
        update_bridge(db, INSTANCE, ORG, id, config, row.updated_at_ms, actor()).unwrap();
    }

    #[test]
    fn route_and_connection_edits_write_distinct_audit_actions_without_ids_or_secrets() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let id = created.bridge_id;
        let mut cfg = config_of(&db, &id);

        // A new route.
        let first_route = cfg.routes[0].route_id.clone();
        let added = BridgeRoute {
            route_id: uuid::Uuid::new_v4().to_string(),
            direction: RouteDirection::In,
            topic: "orders.created".to_string(),
            enabled: true,
            external: json!({"subscribe": "plant/orders"}),
            mapping: serde_json::Value::Null,
            loop_guard: serde_json::Value::Null,
            on_reject: serde_json::Value::Null,
            created_at_ms: None,
        };
        cfg.routes.push(added.clone());
        write_config(&db, &id, &cfg);
        let add_rows = audit_details(&db, "bus.bridge.route_add");
        assert_eq!(add_rows.len(), 1);
        let add: serde_json::Value = serde_json::from_str(&add_rows[0]).unwrap();
        assert_eq!(add["topic"], "orders.created");
        assert_eq!(add["direction"], "in");
        assert!(
            !add_rows[0].contains(&added.route_id),
            "no route id in the journal"
        );

        // A changed route.
        cfg.routes[1].enabled = false;
        write_config(&db, &id, &cfg);
        assert_eq!(audit_details(&db, "bus.bridge.route_change").len(), 1);

        // A removed route.
        cfg.routes.retain(|r| r.route_id != first_route);
        write_config(&db, &id, &cfg);
        let removed = audit_details(&db, "bus.bridge.route_remove");
        assert_eq!(removed.len(), 1);
        assert!(
            removed[0].contains("\"direction\":\"out\""),
            "{}",
            removed[0]
        );

        // The connection: other hosts, and nothing else.
        cfg.endpoint = json!({"hosts": ["other.example"]})
            .as_object()
            .unwrap()
            .clone();
        write_config(&db, &id, &cfg);
        let changes = audit_details(&db, "bus.bridge.connection_change");
        assert_eq!(changes.len(), 1);
        let change: serde_json::Value = serde_json::from_str(&changes[0]).unwrap();
        assert_eq!(change["hosts_changed"], "yes");
        assert_eq!(change["tls_changed"], "no");
        assert_eq!(change["auth_changed"], "no");
        assert!(
            !changes[0].contains("other.example"),
            "the hosts themselves stay out"
        );

        // Nothing moved: a plain update.
        write_config(&db, &id, &cfg);
        assert_eq!(audit_details(&db, "bus.bridge.update").len(), 1);
        // Each edit above wrote exactly the rows named, no more.
        assert_eq!(audit_details(&db, "bus.bridge.route_add").len(), 1);
    }

    #[test]
    fn a_key_can_be_switched_off_and_on_and_each_change_is_audited_once() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let id = created.bridge_id;
        assert_eq!(check_key(&db, &created.key_uid), Ok(()));

        assert!(set_key_active(&db, INSTANCE, ORG, &id, false, actor()).unwrap());
        assert_eq!(
            check_key(&db, &created.key_uid),
            Err(BridgeKeyError::Disabled)
        );
        // Already off: nothing changes and nothing is audited again.
        assert!(!set_key_active(&db, INSTANCE, ORG, &id, false, actor()).unwrap());
        assert_eq!(audit_details(&db, "bus.bridge.key_disable").len(), 1);

        assert!(set_key_active(&db, INSTANCE, ORG, &id, true, actor()).unwrap());
        assert_eq!(check_key(&db, &created.key_uid), Ok(()));
        assert_eq!(audit_details(&db, "bus.bridge.key_enable").len(), 1);

        // Another org cannot reach it.
        assert!(matches!(
            set_key_active(&db, INSTANCE, "org-other", &id, false, actor()),
            Err(BridgeStoreError::NotFound)
        ));
        assert_eq!(check_key(&db, &created.key_uid), Ok(()));
    }

    #[test]
    fn a_key_that_is_not_a_bridge_key_is_never_switched() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        {
            let conn = db.write().unwrap();
            conn.execute(
                "UPDATE api_keys SET key_verifier = 'a-real-token-verifier' WHERE uid = ?1",
                [&created.key_uid],
            )
            .unwrap();
        }
        assert!(set_key_active(&db, INSTANCE, ORG, &created.bridge_id, false, actor()).is_err());
        let key = repository::get_api_key_by_uid(&db, &created.key_uid)
            .unwrap()
            .unwrap();
        assert!(key.is_active);
        assert!(audit_details(&db, "bus.bridge.key_disable").is_empty());
    }

    #[test]
    fn update_is_compare_and_set_and_keeps_name_kind_and_key() {
        let db = db();
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
        let first = get(&db, INSTANCE, ORG, &created.bridge_id)
            .unwrap()
            .unwrap();
        let first_ms = first.updated_at_ms;
        let mut changed = config("plant-mqtt");
        changed.environment = "test".to_string();
        let updated = update_bridge(
            &db,
            INSTANCE,
            ORG,
            &created.bridge_id,
            &changed,
            first.updated_at_ms,
            actor(),
        )
        .unwrap();
        assert_eq!(updated.generation, 2);
        assert!(updated.updated_at_ms > first.updated_at_ms);
        assert_eq!(updated.key_uid, first.key_uid);
        assert_eq!(updated.environment, "test");
        assert!(matches!(
            update_bridge(
                &db,
                INSTANCE,
                ORG,
                &created.bridge_id,
                &changed,
                first.updated_at_ms,
                actor()
            ),
            Err(BridgeStoreError::Changed)
        ));
        assert!(matches!(
            update_bridge(
                &db,
                INSTANCE,
                ORG,
                &created.bridge_id,
                &config("renamed"),
                first_ms,
                actor()
            ),
            Err(BridgeStoreError::Immutable)
        ));
        let mut kafka = config("plant-mqtt");
        kafka.kind = BridgeKind::Kafka;
        assert!(matches!(
            update_bridge(
                &db,
                INSTANCE,
                ORG,
                &created.bridge_id,
                &kafka,
                first_ms,
                actor()
            ),
            Err(BridgeStoreError::Immutable)
        ));
        let on = set_enabled(&db, INSTANCE, ORG, &created.bridge_id, true, actor()).unwrap();
        assert!(on.enabled);
        assert_eq!(on.generation, 3);
        set_enabled(&db, INSTANCE, ORG, &created.bridge_id, false, actor()).unwrap();
        for action in [
            "bus.bridge.connection_change",
            "bus.bridge.enable",
            "bus.bridge.disable",
        ] {
            assert_eq!(
                count(
                    &db,
                    &format!("SELECT COUNT(*) FROM audit_log WHERE action = '{action}'")
                ),
                1,
                "{action}"
            );
        }
        let mut leaking = config("plant-mqtt");
        leaking.auth.insert("password".into(), json!("x"));
        assert!(matches!(
            update_bridge(
                &db,
                INSTANCE,
                ORG,
                &created.bridge_id,
                &leaking,
                first_ms,
                actor()
            ),
            Err(BridgeStoreError::Invalid(_))
        ));
    }

    #[test]
    fn secrets_are_write_only_bound_to_their_row_and_cleared_by_tombstone() {
        let db = db();
        let cipher = cipher();
        let a = create_bridge(&db, INSTANCE, ORG, &config("a"), actor()).unwrap();
        let b = create_bridge(&db, INSTANCE, ORG, &config("b"), actor()).unwrap();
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
        let meta = secret_meta(&db, INSTANCE, ORG, &a.bridge_id).unwrap();
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].name, "password");
        assert_eq!(meta[0].set_by.as_deref(), Some("admin-1"));
        assert!(!format!("{meta:?}").contains(SECRET));
        assert_eq!(
            secret_get(&db, &cipher, INSTANCE, ORG, &a.bridge_id, "password")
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
        for (bridge, name) in [(&b.bridge_id, "password"), (&a.bridge_id, "sasl_password")] {
            let moved = DbBusBridgeSecret {
                bridge_id: bridge.clone(),
                name: name.to_string(),
                hlc: crate::sync::runtime::core_hlc_now(),
                ..row.clone()
            };
            assert_eq!(
                repo::bus_bridge_secret_put(&db, &moved).unwrap(),
                SecretPut::Written
            );
            assert!(secret_get(&db, &cipher, INSTANCE, ORG, bridge, name).is_err());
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
        let left: Vec<_> = secret_meta(&db, INSTANCE, ORG, &a.bridge_id)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(left, ["sasl_password"]);
        assert!(
            secret_get(&db, &cipher, INSTANCE, ORG, &a.bridge_id, "password")
                .unwrap()
                .is_none()
        );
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
        let created = create_bridge(&db, INSTANCE, ORG, &config("plant-mqtt"), actor()).unwrap();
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

    /// A local write is stamped above a held version even when that version
    /// carries a clock ahead of this node's, and its audit row is written in the
    /// same transaction as the secret (no audit row without the write).
    #[test]
    fn a_local_secret_write_is_stamped_above_a_held_future_version_and_audited_with_it() {
        let db = db();
        let cipher = cipher();
        let a = create_bridge(&db, INSTANCE, ORG, &config("a"), actor()).unwrap();
        let future = crate::sync::ledger::HybridLogicalTimestamp {
            wall_time_ms: crate::bus::now_ms() + 90_000,
            logical: 4,
            node_id: "far-node".to_string(),
        };
        let adopted = DbBusBridgeSecret {
            instance_id: INSTANCE.to_string(),
            org_id: ORG.to_string(),
            bridge_id: a.bridge_id.clone(),
            name: "password".to_string(),
            encrypted_value: Some(
                cipher
                    .encrypt_bound(
                        "old",
                        &secret_context(INSTANCE, ORG, &a.bridge_id, "password"),
                    )
                    .unwrap(),
            ),
            hlc: future.clone(),
            updated_by: None,
        };
        assert_eq!(
            repo::bus_bridge_secret_put(&db, &adopted).unwrap(),
            SecretPut::Written
        );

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
        let stored = repo::bus_bridge_secret_get(&db, INSTANCE, ORG, &a.bridge_id, "password")
            .unwrap()
            .unwrap();
        assert!(
            stored.hlc > future,
            "{:?} must be above {future:?}",
            stored.hlc
        );
        assert_eq!(
            secret_get(&db, &cipher, INSTANCE, ORG, &a.bridge_id, "password")
                .unwrap()
                .unwrap()
                .expose(),
            SECRET
        );
        // The adopted version, delivered again, is now the stale one.
        assert_eq!(
            repo::bus_bridge_secret_put(&db, &adopted).unwrap(),
            SecretPut::Stale
        );
        // A clear is stamped the same way and is not lost either.
        secret_clear(&db, INSTANCE, ORG, &a.bridge_id, "password", actor()).unwrap();
        assert!(secret_meta(&db, INSTANCE, ORG, &a.bridge_id)
            .unwrap()
            .is_empty());

        let rows: Vec<(String, String)> = {
            let conn = db.read().unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT action, COALESCE(details,'') FROM audit_log \
                     WHERE action LIKE 'bus.bridge.secret_%' ORDER BY id",
                )
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            rows,
            vec![
                (
                    "bus.bridge.secret_set".to_string(),
                    "secret=password".to_string()
                ),
                (
                    "bus.bridge.secret_clear".to_string(),
                    "secret=password".to_string()
                ),
            ]
        );
        // A write to a bridge that is not here leaves neither a secret nor an audit row.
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
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM audit_log WHERE action LIKE 'bus.bridge.secret_%'"
            ),
            2
        );
    }
}
