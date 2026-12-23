// =============================================================================
// File: db/repository/bus_bridges.rs - TentaBus bridges (migration v216)
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 13. `bus_bridges` is the replicated
// configuration (`core.bus_bridge`, whole-row JSON like `core.bus_field_policy`,
// no secret anywhere on the row). `bus_bridge_secrets` never replicates through
// the ledger: it travels sealed per recipient over `SharedSecretsSync`.
//
// A bridge owns one dedicated general API key. The key is made and removed in
// the same transaction as the bridge row and is stored with a placeholder that
// is not a token verifier (`NO_TOKEN_VERIFIER_PREFIX`), so no token exists for
// it, now or after a rotation (refused here, at the lowest layer).
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use rusqlite::OptionalExtension;

use super::*;

/// What a bridge key stores in `api_keys.key_verifier` instead of the HMAC of a
/// token. A real verifier is 64 lowercase hex characters, so this can never be
/// produced from any presented token.
pub const NO_TOKEN_VERIFIER_PREFIX: &str = "no-token:";

/// `key_prefix` shown for a bridge key in the key list.
const BRIDGE_KEY_PREFIX: &str = "bridge";

/// Whether `candidate` has the shape of a token verifier (64 lowercase hex
/// characters). Anything else is never compared against a stored verifier.
pub fn is_token_verifier(candidate: &str) -> bool {
    candidate.len() == 64
        && candidate
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Typed failures the lifecycle callers map to their own errors; carried inside
/// `anyhow::Error` and recovered with `downcast_ref`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeRepoError {
    /// The key belongs to a bridge: it has no token, cannot get one, and goes
    /// with its bridge.
    #[error("the key belongs to a bridge; it has no token and is removed with the bridge")]
    KeyProtected,
    #[error("a bridge with this name already exists in the instance")]
    NameTaken,
    #[error("the bridge does not exist")]
    NotFound,
    /// The stored bridge is not at the `updated_at_ms` the caller expected.
    #[error("the bridge was changed meanwhile")]
    Changed,
}

/// One row of `bus_bridges`. There is deliberately no secret field.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DbBusBridge {
    pub instance_id: String,
    pub org_id: String,
    pub bridge_id: String,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub environment: String,
    pub endpoint_json: String,
    pub tls_json: String,
    pub auth_json: String,
    #[serde(default)]
    pub limits_json: Option<String>,
    pub routes_json: String,
    pub key_uid: String,
    #[serde(default)]
    pub created_by: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub generation: i64,
}

const BRIDGE_COLUMNS: &str = "instance_id, org_id, bridge_id, name, kind, enabled, environment, \
     endpoint_json, tls_json, auth_json, limits_json, routes_json, key_uid, created_by, \
     created_at_ms, updated_at_ms, generation";

fn map_bridge_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DbBusBridge> {
    Ok(DbBusBridge {
        instance_id: row.get(0)?,
        org_id: row.get(1)?,
        bridge_id: row.get(2)?,
        name: row.get(3)?,
        kind: row.get(4)?,
        enabled: row.get::<_, i64>(5)? != 0,
        environment: row.get(6)?,
        endpoint_json: row.get(7)?,
        tls_json: row.get(8)?,
        auth_json: row.get(9)?,
        limits_json: row.get(10)?,
        routes_json: row.get(11)?,
        key_uid: row.get(12)?,
        created_by: row.get(13)?,
        created_at_ms: row.get(14)?,
        updated_at_ms: row.get(15)?,
        generation: row.get(16)?,
    })
}

/// Whether the key stores the no-token placeholder. Derived from the key row
/// alone: the key replicates to every node, the bridge row only to the nodes
/// that host the instance.
pub fn key_is_bridge_key_tx(tx: &rusqlite::Transaction<'_>, uid: &str) -> Result<bool> {
    let verifier: Option<String> = tx
        .query_row(
            "SELECT key_verifier FROM api_keys WHERE uid = ?1",
            rusqlite::params![uid],
            |r| r.get(0),
        )
        .optional()?;
    Ok(verifier.is_some_and(|v| v.starts_with(NO_TOKEN_VERIFIER_PREFIX)))
}

/// `key_is_bridge_key_tx` for a caller without a transaction.
pub fn key_is_bridge_key(pool: &DbPool, uid: &str) -> Result<bool> {
    let conn = acquire_read(pool)?;
    let verifier: Option<String> = conn
        .query_row(
            "SELECT key_verifier FROM api_keys WHERE uid = ?1",
            rusqlite::params![uid],
            |r| r.get(0),
        )
        .optional()?;
    Ok(verifier.is_some_and(|v| v.starts_with(NO_TOKEN_VERIFIER_PREFIX)))
}

// ---------------------------------------------------------------------------
// Ledger capture
// ---------------------------------------------------------------------------

fn bridge_resource_id(row: &DbBusBridge) -> String {
    crate::sync::resource_id::composite_resource_id(&[
        &row.instance_id,
        &row.org_id,
        &row.bridge_id,
    ])
}

/// The one field a `core.bus_bridge` operation carries: the whole row as JSON.
/// `DbBusBridge` has no secret to leak into it.
fn bridge_changed_fields(
    row: &DbBusBridge,
) -> Result<BTreeMap<String, crate::sync::ledger::FieldValue>> {
    let mut changed_fields = BTreeMap::new();
    changed_fields.insert(
        "row_json".to_string(),
        field_string(&serde_json::to_string(row)?),
    );
    Ok(changed_fields)
}

/// Mints the `core.bus_bridge` operation for one local write.
pub(crate) fn bus_bridge_write_capture(
    row: &DbBusBridge,
    action: crate::sync::runtime::SqlWriteAction,
) -> Result<crate::sync::core_capture::CoreWriteCapture> {
    use crate::sync::core_registry::CoreSyncResourceKind;
    Ok(crate::sync::core_capture::CoreWriteCapture::new(
        CoreSyncResourceKind::BusBridge,
        row.org_id.clone(),
        bridge_resource_id(row),
        action,
        bridge_changed_fields(row)?,
        None,
        crate::sync::runtime::core_hlc_now(),
        crate::sync::runtime::core_epoch(),
    ))
}

/// Records the capture of one bridge write INSIDE the writer transaction, the
/// way the key's own capture is: the row and its operation commit together, so
/// there is no window in which the row exists and its operation does not.
fn record_bridge_capture_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbBusBridge,
    action: crate::sync::runtime::SqlWriteAction,
) -> Result<()> {
    record_core_capture_for_org_tx(
        tx,
        crate::sync::core_registry::CoreSyncResourceKind::BusBridge,
        &row.org_id,
        bridge_resource_id(row),
        action,
        bridge_changed_fields(row)?,
        None,
    )?;
    Ok(())
}

/// Publishes one capture outside any write transaction. Only the first-sync
/// backfill needs this (a single-node install has no sync runtime: `Ok(None)`,
/// the local row stays the truth); every lifecycle write records its capture
/// in its own transaction.
pub(crate) fn publish_bus_bridge_capture(
    pool: &DbPool,
    row: &DbBusBridge,
    action: crate::sync::runtime::SqlWriteAction,
) -> Result<bool> {
    let capture = bus_bridge_write_capture(row, action)?;
    let resource_id = capture.resource_id.clone();
    let hlc = capture.hlc.clone();
    let Some(_recorded) = crate::sync::runtime::record_core_capture(capture)? else {
        return Ok(false);
    };
    let descriptor = crate::sync::core_registry::descriptor_for_kind(
        crate::sync::core_registry::CoreSyncResourceKind::BusBridge,
    );
    let conn = acquire(pool)?;
    conn.execute(
        "INSERT INTO core_resource_versions (resource_type, resource_id, hlc_wall, hlc_logical, hlc_node) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(resource_type, resource_id) DO UPDATE SET \
         hlc_wall = excluded.hlc_wall, hlc_logical = excluded.hlc_logical, hlc_node = excluded.hlc_node",
        rusqlite::params![
            descriptor.resource_type,
            resource_id,
            hlc.wall_time_ms,
            hlc.logical as i64,
            hlc.node_id,
        ],
    )?;
    Ok(true)
}

/// Every bridge on this node, for the first-sync backfill.
pub(crate) fn bus_bridges_all_tx(tx: &rusqlite::Transaction<'_>) -> Result<Vec<DbBusBridge>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {BRIDGE_COLUMNS} FROM bus_bridges ORDER BY instance_id, org_id, bridge_id"
    ))?;
    let rows = stmt
        .query_map([], map_bridge_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

pub fn bus_bridge_get(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<Option<DbBusBridge>> {
    let conn = acquire_read(pool)?;
    conn.query_row(
        &format!(
            "SELECT {BRIDGE_COLUMNS} FROM bus_bridges \
             WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3"
        ),
        rusqlite::params![instance_id, org_id, bridge_id],
        map_bridge_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn bus_bridge_list(pool: &DbPool, instance_id: &str, org_id: &str) -> Result<Vec<DbBusBridge>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {BRIDGE_COLUMNS} FROM bus_bridges \
         WHERE instance_id = ?1 AND org_id = ?2 ORDER BY name"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id, org_id], map_bridge_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Every bridge of an instance, across organisations (the runtime's view).
pub fn bus_bridge_list_instance(pool: &DbPool, instance_id: &str) -> Result<Vec<DbBusBridge>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {BRIDGE_COLUMNS} FROM bus_bridges WHERE instance_id = ?1 ORDER BY org_id, name"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], map_bridge_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Every bridge of an organisation, across instances.
pub fn bus_bridge_list_org(pool: &DbPool, org_id: &str) -> Result<Vec<DbBusBridge>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {BRIDGE_COLUMNS} FROM bus_bridges WHERE org_id = ?1 ORDER BY name, instance_id"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![org_id], map_bridge_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The bridge a key belongs to, if the bridge is hosted on this node.
pub fn bus_bridge_find_by_key_uid(pool: &DbPool, key_uid: &str) -> Result<Option<DbBusBridge>> {
    let conn = acquire_read(pool)?;
    conn.query_row(
        &format!("SELECT {BRIDGE_COLUMNS} FROM bus_bridges WHERE key_uid = ?1"),
        rusqlite::params![key_uid],
        map_bridge_row,
    )
    .optional()
    .map_err(Into::into)
}

// ---------------------------------------------------------------------------
// Lifecycle (bridge + key in one transaction)
// ---------------------------------------------------------------------------

/// Creates the bridge and its dedicated key atomically. `row.key_uid`,
/// `generation` and `enabled` are decided here (a bridge starts paused). No
/// token is generated, hashed or returned: the key stores the placeholder.
/// `decisions` are audit rows `(action, details)` of what the author decided
/// with this bridge, written in the same transaction.
pub fn bus_bridge_create_with_key(
    pool: &DbPool,
    mut row: DbBusBridge,
    key_name: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
    decisions: &[(String, String)],
) -> Result<DbBusBridge> {
    let key_uid = uuid::Uuid::new_v4().to_string();
    let placeholder = format!(
        "{NO_TOKEN_VERIFIER_PREFIX}{}",
        uuid::Uuid::new_v4().simple()
    );
    row.key_uid = key_uid.clone();
    row.enabled = false;
    row.generation = 1;
    let created = with_writer_tx(pool, |tx| {
        // Before the key: the deletion of the organization lists its bridges
        // once, and one created behind that list would stay with its key.
        super::erasures::refuse_if_deleted_tx(tx, &row.org_id)?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM bus_bridges \
             WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3)",
            rusqlite::params![row.instance_id, row.org_id, row.name],
            |r| r.get(0),
        )?;
        if taken {
            return Err(BridgeRepoError::NameTaken.into());
        }
        tx.execute(
            "INSERT INTO api_keys (uid, key_verifier, key_prefix, name, key_type, subject_id, rate_limit_rps) \
             VALUES (?1, ?2, ?3, ?4, 'general', NULL, 60)",
            rusqlite::params![key_uid, placeholder, BRIDGE_KEY_PREFIX, key_name],
        )?;
        record_core_capture_tx(
            tx,
            crate::sync::core_registry::CoreSyncResourceKind::ApiKey,
            key_uid.clone(),
            crate::sync::runtime::SqlWriteAction::Insert,
            api_key_changed_fields(
                &placeholder,
                BRIDGE_KEY_PREFIX,
                key_name,
                "general",
                None,
                60,
                true,
            ),
            None,
        )?;
        tx.execute(
            &format!(
                "INSERT INTO bus_bridges ({BRIDGE_COLUMNS}) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)"
            ),
            rusqlite::params![
                row.instance_id,
                row.org_id,
                row.bridge_id,
                row.name,
                row.kind,
                row.enabled as i64,
                row.environment,
                row.endpoint_json,
                row.tls_json,
                row.auth_json,
                row.limits_json,
                row.routes_json,
                row.key_uid,
                row.created_by,
                row.created_at_ms,
                row.updated_at_ms,
                row.generation,
            ],
        )?;
        record_bridge_capture_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Update)?;
        log_audit_tx(
            tx,
            actor_user_id,
            None,
            "apikey.create",
            Some(&format!("apikey:{key_uid}")),
            Some(&format!("{key_name} (general, bridge, no token)")),
            None,
            node_id,
        )?;
        log_audit_tx(
            tx,
            actor_user_id,
            None,
            "bus.bridge.create",
            Some(&format!("bridge:{}", row.bridge_id)),
            Some(&format!(
                "name={} kind={} instance={} key={} routes_json_bytes={}",
                row.name,
                row.kind,
                row.instance_id,
                row.key_uid,
                row.routes_json.len()
            )),
            None,
            node_id,
        )?;
        for (action, details) in decisions {
            log_audit_tx(
                tx,
                actor_user_id,
                None,
                action,
                Some(&format!("bridge:{}", row.bridge_id)),
                Some(details),
                None,
                node_id,
            )?;
        }
        Ok(row.clone())
    })?;
    Ok(created)
}

/// What a config write may change; `key_uid`, `name`, `kind`, `enabled` and the
/// creation stamp stay as stored (`enabled` has its own write,
/// `bus_bridge_set_enabled`, so neither can overwrite the other).
pub struct BridgeConfigUpdate {
    pub environment: String,
    pub endpoint_json: String,
    pub tls_json: String,
    pub auth_json: String,
    pub limits_json: Option<String>,
    pub routes_json: String,
}

pub(super) fn bridge_in_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<Option<DbBusBridge>> {
    Ok(tx
        .query_row(
            &format!(
                "SELECT {BRIDGE_COLUMNS} FROM bus_bridges \
                 WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3"
            ),
            rusqlite::params![instance_id, org_id, bridge_id],
            map_bridge_row,
        )
        .optional()?)
}

/// Writes the changed columns of `row` (everything a lifecycle write may touch),
/// stamps a new version and records the capture, all in the caller's
/// transaction.
fn commit_bridge_change_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &mut DbBusBridge,
    audits: &[(String, String)],
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<()> {
    row.updated_at_ms = crate::bus::now_ms().max(row.updated_at_ms + 1);
    row.generation += 1;
    tx.execute(
        "UPDATE bus_bridges SET environment = ?4, endpoint_json = ?5, tls_json = ?6, \
         auth_json = ?7, limits_json = ?8, routes_json = ?9, enabled = ?10, \
         updated_at_ms = ?11, generation = ?12 \
         WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
        rusqlite::params![
            row.instance_id,
            row.org_id,
            row.bridge_id,
            row.environment,
            row.endpoint_json,
            row.tls_json,
            row.auth_json,
            row.limits_json,
            row.routes_json,
            row.enabled as i64,
            row.updated_at_ms,
            row.generation,
        ],
    )?;
    record_bridge_capture_tx(tx, row, crate::sync::runtime::SqlWriteAction::Update)?;
    for (action, details) in audits {
        log_audit_tx(
            tx,
            actor_user_id,
            None,
            action,
            Some(&format!("bridge:{}", row.bridge_id)),
            Some(details),
            None,
            node_id,
        )?;
    }
    Ok(())
}

/// The plain `name=.. enabled=..` details of a lifecycle audit row.
fn plain_details(row: &DbBusBridge) -> String {
    format!("name={} enabled={}", row.name, row.enabled)
}

fn route_objects(routes_json: &str) -> BTreeMap<String, serde_json::Value> {
    serde_json::from_str::<Vec<serde_json::Value>>(routes_json)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let id = r.get("route_id")?.as_str()?.to_string();
            Some((id, r))
        })
        .collect()
}

/// What a configuration write changed, as one audit row per kind of change:
/// `route_add`, `route_change` and `route_remove` (one per route; the details
/// carry the topic and direction, never the route id or the mapping) and one
/// `connection_change` (which parts moved, as yes/no flags). A write that
/// changes none of these is a plain `update`.
fn update_audits(old: &DbBusBridge, new: &DbBusBridge) -> Vec<(String, String)> {
    let host_part = |endpoint_json: &str| -> (String, String) {
        let value: serde_json::Value =
            serde_json::from_str(endpoint_json).unwrap_or(serde_json::Value::Null);
        let hosts = format!(
            "{}|{}",
            value.get("hosts").unwrap_or(&serde_json::Value::Null),
            value.get("port").unwrap_or(&serde_json::Value::Null)
        );
        let mut rest = value;
        if let Some(map) = rest.as_object_mut() {
            map.remove("hosts");
            map.remove("port");
        }
        (hosts, rest.to_string())
    };
    let (old_hosts, old_options) = host_part(&old.endpoint_json);
    let (new_hosts, new_options) = host_part(&new.endpoint_json);
    let flags = [
        ("hosts_changed", old_hosts != new_hosts),
        ("options_changed", old_options != new_options),
        ("tls_changed", old.tls_json != new.tls_json),
        ("auth_changed", old.auth_json != new.auth_json),
        ("limits_changed", old.limits_json != new.limits_json),
        ("environment_changed", old.environment != new.environment),
    ];
    let mut audits = Vec::new();
    let (before, after) = (
        route_objects(&old.routes_json),
        route_objects(&new.routes_json),
    );
    let describe = |route: &serde_json::Value| {
        serde_json::json!({
            "name": new.name,
            "topic": route.get("topic").and_then(|v| v.as_str()).unwrap_or(""),
            "direction": route.get("direction").and_then(|v| v.as_str()).unwrap_or(""),
        })
        .to_string()
    };
    for (id, route) in &after {
        match before.get(id) {
            None => audits.push(("bus.bridge.route_add".to_string(), describe(route))),
            Some(was) if was != route => {
                audits.push(("bus.bridge.route_change".to_string(), describe(route)))
            }
            Some(_) => {}
        }
    }
    for (id, route) in &before {
        if !after.contains_key(id) {
            audits.push(("bus.bridge.route_remove".to_string(), describe(route)));
        }
    }
    if flags.iter().any(|(_, changed)| *changed) {
        let mut details = serde_json::Map::new();
        details.insert("name".to_string(), new.name.clone().into());
        for (name, changed) in flags {
            details.insert(name.to_string(), if changed { "yes" } else { "no" }.into());
        }
        audits.push((
            "bus.bridge.connection_change".to_string(),
            serde_json::Value::Object(details).to_string(),
        ));
    }
    if audits.is_empty() {
        audits.push(("bus.bridge.update".to_string(), plain_details(new)));
    }
    audits
}

/// Replaces the mutable configuration, only while the stored row still carries
/// `expected_updated_at_ms` (checked in the same transaction, and required: a
/// caller that did not read the row has no business overwriting it). `enabled`
/// is whatever the row holds inside this transaction, so a concurrent
/// enable/disable is never undone by a stale copy. Bumps `generation`, and gives
/// the row an `updated_at_ms` above the stored one. `decisions` are audit rows
/// `(action, details)` of what the author decided with this change, written in
/// the same transaction.
#[allow(clippy::too_many_arguments)]
pub fn bus_bridge_update(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    expected_updated_at_ms: i64,
    change: &BridgeConfigUpdate,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
    decisions: &[(String, String)],
) -> Result<DbBusBridge> {
    with_writer_tx(pool, |tx| {
        let Some(mut row) = bridge_in_tx(tx, instance_id, org_id, bridge_id)? else {
            return Err(BridgeRepoError::NotFound.into());
        };
        if row.updated_at_ms != expected_updated_at_ms {
            return Err(BridgeRepoError::Changed.into());
        }
        let before = row.clone();
        row.environment = change.environment.clone();
        row.endpoint_json = change.endpoint_json.clone();
        row.tls_json = change.tls_json.clone();
        row.auth_json = change.auth_json.clone();
        row.limits_json = change.limits_json.clone();
        row.routes_json = change.routes_json.clone();
        let mut audits = update_audits(&before, &row);
        audits.extend(decisions.iter().cloned());
        commit_bridge_change_tx(tx, &mut row, &audits, actor_user_id, node_id)?;
        Ok(row)
    })
}

/// Changes only `enabled`, inside one transaction that reads the row: the
/// configuration written meanwhile by another editor is carried along untouched.
pub fn bus_bridge_set_enabled(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    enabled: bool,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<DbBusBridge> {
    with_writer_tx(pool, |tx| {
        let Some(mut row) = bridge_in_tx(tx, instance_id, org_id, bridge_id)? else {
            return Err(BridgeRepoError::NotFound.into());
        };
        row.enabled = enabled;
        let audits = [(
            if enabled {
                "bus.bridge.enable"
            } else {
                "bus.bridge.disable"
            }
            .to_string(),
            plain_details(&row),
        )];
        commit_bridge_change_tx(tx, &mut row, &audits, actor_user_id, node_id)?;
        Ok(row)
    })
}

/// Switches the key of a bridge on or off: the bridge stops with
/// `key_disabled` and starts again when the key is back. Only a bridge key
/// is touched; any other key under a corrupted `key_uid` is refused. Audited
/// in the same transaction as `bus.bridge.key_disable` / `key_enable`, and
/// nothing is written (or audited) when the key already is in that state.
/// Returns whether the state changed.
pub fn bus_bridge_set_key_active(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    active: bool,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<bool> {
    with_writer_tx(pool, |tx| {
        let Some(bridge) = bridge_in_tx(tx, instance_id, org_id, bridge_id)? else {
            return Err(BridgeRepoError::NotFound.into());
        };
        if !key_is_bridge_key_tx(tx, &bridge.key_uid)? {
            return Err(BridgeRepoError::KeyProtected.into());
        }
        let current: bool = tx.query_row(
            "SELECT is_active FROM api_keys WHERE uid = ?1",
            rusqlite::params![bridge.key_uid],
            |r| r.get(0),
        )?;
        if current == active {
            return Ok(false);
        }
        tx.execute(
            "UPDATE api_keys SET is_active = ?2 WHERE uid = ?1",
            rusqlite::params![bridge.key_uid, active as i64],
        )?;
        record_api_key_full_row_capture_tx(tx, &bridge.key_uid)?;
        log_audit_tx(
            tx,
            actor_user_id,
            None,
            if active {
                "bus.bridge.key_enable"
            } else {
                "bus.bridge.key_disable"
            },
            Some(&format!("bridge:{bridge_id}")),
            // The name only: `enabled` describes the bridge, not the key.
            Some(&format!("name={}", bridge.name)),
            None,
            node_id,
        )?;
        Ok(true)
    })
}

/// What a bridge delete removed.
#[derive(Debug)]
pub struct BridgeDeleted {
    pub bridge: DbBusBridge,
    /// `(resource_type, resource_id, action)` of each right the key held.
    pub rights: Vec<(String, String, String)>,
    pub policies_removed: usize,
    /// The key was not a bridge key (its verifier is a real token verifier), so
    /// it was left alone and the mismatch audited.
    pub key_kept: bool,
}

/// `"<type>:<resource id>:<action>"` of each removed right, for audit details.
pub(crate) fn describe_rights(rights: &[(String, String, String)]) -> Vec<String> {
    rights
        .iter()
        .map(|(resource_type, resource_id, action)| {
            format!("{resource_type}:{resource_id}:{action}")
        })
        .collect()
}

/// Deletes the bridge, its key, the key's rights and field-policy rules and the
/// bridge's secrets in ONE transaction (the bridge's own tombstone is recorded in
/// it). The key goes only when it still is a bridge key; any other key is left
/// as it is and the mismatch audited, so a corrupted `key_uid` can never delete
/// somebody's real key. After the commit the ACL generation moves first (an open
/// consumer re-checks at once), then the rules' tombstones are published; a
/// publish failure is logged and does not undo the committed delete. `None` when
/// there is no such bridge.
pub fn bus_bridge_delete_with_key(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Option<(BridgeDeleted, Vec<DbBusFieldPolicy>)>> {
    let outcome = with_writer_tx(pool, |tx| {
        let Some(bridge) = bridge_in_tx(tx, instance_id, org_id, bridge_id)? else {
            return Ok(None);
        };
        tx.execute(
            "DELETE FROM bus_bridges WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
            rusqlite::params![instance_id, org_id, bridge_id],
        )?;
        tx.execute(
            "DELETE FROM bus_bridge_secrets WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
            rusqlite::params![instance_id, org_id, bridge_id],
        )?;
        // Every node removes the bridges of a deleted organization itself: one
        // that was off still has to read from the row which databases the bridge
        // wrote to (`erasures::org_erasure_begin_tx`).
        if !super::erasures::org_is_deleted_tx(tx, org_id)? {
            record_bridge_capture_tx(tx, &bridge, crate::sync::runtime::SqlWriteAction::Delete)?;
        }
        let key_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM api_keys WHERE uid = ?1)",
            rusqlite::params![bridge.key_uid],
            |r| r.get(0),
        )?;
        let is_bridge_key = key_is_bridge_key_tx(tx, &bridge.key_uid)?;
        let (rights, policies) = if is_bridge_key {
            let (_, rights, policies) = delete_api_key_in_tx(tx, &bridge.key_uid)?;
            (rights, policies)
        } else {
            if key_exists {
                log_audit_tx(
                    tx,
                    actor_user_id,
                    None,
                    "bus.bridge.key_refused",
                    Some(&format!("apikey:{}", bridge.key_uid)),
                    Some("attempted=delete_with_bridge; kept: the key is not a bridge key"),
                    None,
                    node_id,
                )?;
            }
            (Vec::new(), Vec::new())
        };
        let removed = describe_rights(&rights);
        if is_bridge_key {
            log_audit_tx(
                tx,
                actor_user_id,
                None,
                "apikey.delete",
                Some(&format!("apikey:{}", bridge.key_uid)),
                Some(
                    &serde_json::json!({
                        "rights_removed": removed,
                        "policies_removed": policies.len(),
                    })
                    .to_string(),
                ),
                None,
                node_id,
            )?;
        }
        log_audit_tx(
            tx,
            actor_user_id,
            None,
            "bus.bridge.delete",
            Some(&format!("bridge:{bridge_id}")),
            Some(
                &serde_json::json!({
                    "name": bridge.name,
                    "key_uid": bridge.key_uid,
                    "key_kept": key_exists && !is_bridge_key,
                    "rights_removed": removed,
                    "policies_removed": policies.len(),
                })
                .to_string(),
            ),
            None,
            node_id,
        )?;
        let policies_removed = policies.len();
        Ok(Some((
            BridgeDeleted {
                bridge,
                rights,
                policies_removed,
                key_kept: key_exists && !is_bridge_key,
            },
            policies,
        )))
    })?;
    if let Some((_, policies)) = &outcome {
        crate::services::bus_authorizer::bump_acl_generation();
        publish_field_policy_tombstones(pool, policies);
    }
    Ok(outcome)
}

/// Deletes every bridge of `(instance_id, org_id)` with its key, rights, rules
/// and secrets (GDPR org purge). Returns how many bridges were removed.
pub fn bus_bridge_delete_by_org(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Vec<BridgeDeleted>> {
    let mut removed = Vec::new();
    for bridge in bus_bridge_list(pool, instance_id, org_id)? {
        if let Some((deleted, _)) = bus_bridge_delete_with_key(
            pool,
            instance_id,
            org_id,
            &bridge.bridge_id,
            actor_user_id,
            node_id,
        )? {
            removed.push(deleted);
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Secrets (local; sealed transport in mesh/shared_secrets.rs)
// ---------------------------------------------------------------------------

/// One row of `bus_bridge_secrets`. `encrypted_value` is `None` for a cleared
/// tombstone. The ciphertext is never decrypted here.
#[derive(Clone)]
pub struct DbBusBridgeSecret {
    pub instance_id: String,
    pub org_id: String,
    pub bridge_id: String,
    pub name: String,
    /// Where the bridge connected to when the secret was entered
    /// (`bus::bridge::store::place_of`): it is given to a connection to no other.
    pub place: String,
    pub encrypted_value: Option<String>,
    pub hlc: crate::sync::ledger::HybridLogicalTimestamp,
    pub updated_by: Option<String>,
}

impl std::fmt::Debug for DbBusBridgeSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbBusBridgeSecret")
            .field("instance_id", &self.instance_id)
            .field("bridge_id", &self.bridge_id)
            .field("name", &self.name)
            .field("set", &self.encrypted_value.is_some())
            .finish_non_exhaustive()
    }
}

const SECRET_COLUMNS: &str = "instance_id, org_id, bridge_id, name, encrypted_value, \
     hlc_wall_ms, hlc_logical, hlc_node, updated_by, place";

fn map_secret_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DbBusBridgeSecret> {
    Ok(DbBusBridgeSecret {
        instance_id: row.get(0)?,
        org_id: row.get(1)?,
        bridge_id: row.get(2)?,
        name: row.get(3)?,
        encrypted_value: row.get(4)?,
        hlc: crate::sync::ledger::HybridLogicalTimestamp {
            wall_time_ms: row.get(5)?,
            logical: row.get::<_, i64>(6)? as u32,
            node_id: row.get(7)?,
        },
        updated_by: row.get(8)?,
        place: row.get(9)?,
    })
}

/// What a secret write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretPut {
    Written,
    /// The held version is the same or newer: nothing changed.
    Stale,
    /// The bridge row is not on this node.
    NotFound,
}

/// The audit entry a local secret write carries, written in the same
/// transaction as the secret.
pub struct LocalSecretAudit<'a> {
    pub action: &'a str,
    pub actor_user_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    /// Why, as a stable token (`hosts_changed`); `None` for an operator's own write.
    pub reason: Option<&'a str>,
}

fn held_secret_hlc_tx(
    tx: &rusqlite::Transaction<'_>,
    secret: &DbBusBridgeSecret,
) -> Result<Option<crate::sync::ledger::HybridLogicalTimestamp>> {
    let held: Option<(i64, i64, String)> = tx
        .query_row(
            "SELECT hlc_wall_ms, hlc_logical, hlc_node FROM bus_bridge_secrets \
             WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3 AND name = ?4",
            rusqlite::params![
                secret.instance_id,
                secret.org_id,
                secret.bridge_id,
                secret.name
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(held.map(
        |(wall, logical, node)| crate::sync::ledger::HybridLogicalTimestamp {
            wall_time_ms: wall,
            logical: logical as u32,
            node_id: node,
        },
    ))
}

fn secret_upsert_tx(tx: &rusqlite::Transaction<'_>, secret: &DbBusBridgeSecret) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO bus_bridge_secrets ({SECRET_COLUMNS}) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) \
             ON CONFLICT(instance_id, org_id, bridge_id, name) DO UPDATE SET \
             encrypted_value = excluded.encrypted_value, hlc_wall_ms = excluded.hlc_wall_ms, \
             hlc_logical = excluded.hlc_logical, hlc_node = excluded.hlc_node, \
             updated_by = excluded.updated_by, place = excluded.place"
        ),
        rusqlite::params![
            secret.instance_id,
            secret.org_id,
            secret.bridge_id,
            secret.name,
            secret.encrypted_value,
            secret.hlc.wall_time_ms,
            secret.hlc.logical as i64,
            secret.hlc.node_id,
            secret.updated_by,
            secret.place,
        ],
    )?;
    Ok(())
}

fn bridge_exists_tx(tx: &rusqlite::Transaction<'_>, secret: &DbBusBridgeSecret) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM bus_bridges \
         WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3)",
        rusqlite::params![secret.instance_id, secret.org_id, secret.bridge_id],
        |r| r.get(0),
    )?)
}

/// Adopts a secret that came from another node: stored only when its version
/// is newer than the held one (last writer by HLC) and the bridge row is here.
pub fn bus_bridge_secret_put(pool: &DbPool, secret: &DbBusBridgeSecret) -> Result<SecretPut> {
    with_writer_tx(pool, |tx| {
        if !bridge_exists_tx(tx, secret)? {
            return Ok(SecretPut::NotFound);
        }
        if held_secret_hlc_tx(tx, secret)?.is_some_and(|held| held >= secret.hlc) {
            return Ok(SecretPut::Stale);
        }
        secret_upsert_tx(tx, secret)?;
        Ok(SecretPut::Written)
    })
}

/// A secret written by an operator on this node. It is stamped strictly above
/// whatever version is held (an adopted version may carry a clock ahead of this
/// node's), so a deliberate local write is never lost to the version rule. The
/// audit row commits with the secret.
pub fn bus_bridge_secret_put_local(
    pool: &DbPool,
    secret: &DbBusBridgeSecret,
    audit: &LocalSecretAudit<'_>,
) -> Result<SecretPut> {
    with_writer_tx(pool, |tx| {
        if !bridge_exists_tx(tx, secret)? {
            return Ok(SecretPut::NotFound);
        }
        let mut secret = secret.clone();
        if let Some(held) = held_secret_hlc_tx(tx, &secret)? {
            if held >= secret.hlc {
                secret.hlc = crate::sync::ledger::HybridLogicalTimestamp {
                    wall_time_ms: held.wall_time_ms,
                    logical: held.logical.saturating_add(1),
                    node_id: secret.hlc.node_id.clone(),
                };
            }
        }
        secret_upsert_tx(tx, &secret)?;
        log_audit_tx(
            tx,
            audit.actor_user_id,
            None,
            audit.action,
            Some(&format!("bridge:{}", secret.bridge_id)),
            Some(&match audit.reason {
                Some(reason) => format!("secret={} reason={reason}", secret.name),
                None => format!("secret={}", secret.name),
            }),
            None,
            audit.node_id,
        )?;
        Ok(SecretPut::Written)
    })
}

pub fn bus_bridge_secret_get(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
    name: &str,
) -> Result<Option<DbBusBridgeSecret>> {
    let conn = acquire_read(pool)?;
    conn.query_row(
        &format!(
            "SELECT {SECRET_COLUMNS} FROM bus_bridge_secrets \
             WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3 AND name = ?4"
        ),
        rusqlite::params![instance_id, org_id, bridge_id, name],
        map_secret_row,
    )
    .optional()
    .map_err(Into::into)
}

/// Every secret row of one bridge, tombstones included.
pub fn bus_bridge_secret_list(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<Vec<DbBusBridgeSecret>> {
    bridge_secrets_tx(&*acquire_read(pool)?, instance_id, org_id, bridge_id)
}

/// [`bus_bridge_secret_list`] on a connection the caller holds.
pub(super) fn bridge_secrets_tx(
    conn: &rusqlite::Connection,
    instance_id: &str,
    org_id: &str,
    bridge_id: &str,
) -> Result<Vec<DbBusBridgeSecret>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SECRET_COLUMNS} FROM bus_bridge_secrets \
         WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3 ORDER BY name"
    ))?;
    let rows = stmt
        .query_map(
            rusqlite::params![instance_id, org_id, bridge_id],
            map_secret_row,
        )?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Every secret row on this node (tombstones included), for the sealed sync.
pub fn bus_bridge_secret_list_all(pool: &DbPool) -> Result<Vec<DbBusBridgeSecret>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {SECRET_COLUMNS} FROM bus_bridge_secrets \
         ORDER BY instance_id, org_id, bridge_id, name"
    ))?;
    let rows = stmt
        .query_map([], map_secret_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Whether this node has an installed TentaBus instance with this id (the same
/// predicate the ledger materializer uses, `bus_row_belongs_here`).
pub fn bus_instance_installed(pool: &DbPool, instance_id: &str) -> Result<bool> {
    let conn = acquire_read(pool)?;
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2)",
        rusqlite::params![crate::bus::instance::BusInstanceId::PACKAGE_ID, instance_id],
        |r| r.get(0),
    )?)
}

/// The nodes that hold data of one organization's part of an instance: leader,
/// replica or ISR member of at least one of its partitions, from the replicated assignments. Evaluated
/// at send time, so a node that gains a partition receives the instance's
/// bridge secrets on the next round without anyone doing anything.
pub fn bus_instance_nodes(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
) -> Result<BTreeSet<String>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(
        "SELECT leader_node_id, replicas, isr FROM bus_partition_assignments \
         WHERE instance_id = ?1 AND org_id = ?2",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id, org_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut nodes = BTreeSet::new();
    for (leader, replicas, isr) in rows {
        nodes.insert(leader);
        for raw in [replicas, isr] {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) {
                nodes.extend(list);
            }
        }
    }
    nodes.remove("");
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_the_bridge_row_does_not_exist_for_is_not_found() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let secret = DbBusBridgeSecret {
            instance_id: "tentabus-00000001".to_string(),
            org_id: "default".to_string(),
            bridge_id: "missing".to_string(),
            name: "password".to_string(),
            place: "kafka-1:9092".to_string(),
            encrypted_value: Some("x".to_string()),
            hlc: crate::sync::runtime::core_hlc_now(),
            updated_by: None,
        };
        assert_eq!(
            bus_bridge_secret_put(&db, &secret).unwrap(),
            SecretPut::NotFound
        );
        let audit = LocalSecretAudit {
            action: "bus.bridge.secret_set",
            actor_user_id: None,
            node_id: None,
            reason: None,
        };
        assert_eq!(
            bus_bridge_secret_put_local(&db, &secret, &audit).unwrap(),
            SecretPut::NotFound
        );
        let audits: i64 = db
            .read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 'bus.bridge.secret_set'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audits, 0, "no audit row for a write that did not happen");
    }
}
