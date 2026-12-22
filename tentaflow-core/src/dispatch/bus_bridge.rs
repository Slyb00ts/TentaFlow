// =============================================================================
// File: dispatch/bus_bridge.rs - TentaBus bridge handlers (M5-0e)
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 15. A child module of `dispatch/bus.rs`
// (declared there with `#[path]`) so it reaches the gates and helpers that stay
// private to that file, and `dispatch/mod.rs` needs nothing beyond the variant
// name table.
//
// Every handler is gated by `gate_bridge` (matrix `bus.bridge` AND the
// organisation Admin role), reads included: what a bridge sends where, and how
// it fails, is not information for a reader of the bus. Refusals are stable
// `bus.bridge_*` codes as the first token of the message; the UI words them.
//
// Secrets: the only way in is `secret_set`; no response carries a value, and a
// request holding one prints as `<redacted>`. The audit rows of create, update,
// delete, enable, disable and the secrets are written by the store inside the
// transaction that changes the data; what this file adds is `bus.bridge.test`
// and the confirmation of an unencrypted connection.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use tentaflow_protocol::{
    BusBridgeBlockerWire, BusBridgeConfigWire, BusBridgeCursorResetWire, BusBridgeDetailWire,
    BusBridgeErrorWire, BusBridgeFactWire, BusBridgeHistoryPointWire, BusBridgeJournalEntryWire,
    BusBridgeNodeStatusWire, BusBridgeRemovalWire, BusBridgeRouteStatusWire, BusBridgeRouteWire,
    BusBridgeSecretInputWire, BusBridgeSecretWire, BusBridgeSourcePositionWire,
    BusBridgeSummaryWire, BusBridgeTestStepWire, BusPayload, ProtocolError, ProtocolErrorCode,
};

use super::{
    audit_acl_set, db_err, gate_bridge, require_topic_admin, run_blocking, Gate, HandlerContext,
    SubjectLabels,
};
use crate::bus::bridge::cursor_reset::{self, MoveError, MoveRequest};
use crate::bus::bridge::cursor_store::{BusCursorStore, CursorStore, Loaded};
use crate::bus::bridge::driver::{ResetTo, SourcePosition};
use crate::bus::bridge::journal;
use crate::bus::bridge::model::{
    self, BridgeConfig, BridgeKind, BridgeRoute, BridgeSecret, RouteDirection, SECRET_NAMES,
};
use crate::bus::bridge::status::{self, BridgeSnapshot, BridgeState};
use crate::bus::bridge::store::{self, Actor, BridgeStoreError};
use crate::bus::bridge::{supervisor, test_connection};
use crate::bus::{self, topics, BusService};
use crate::db::repository::bus_bridges::DbBusBridge;
use crate::db::repository::{self, resource_permissions};

/// A node whose newest snapshot is older than this has stopped reporting.
const STALE_AFTER_MS: i64 = 60_000;
/// How long creating a bridge asks nodes it has not heard from what they
/// support.
const CREATE_PROBE: Duration = Duration::from_secs(2);
/// Entries of the journal of a bridge.
const JOURNAL_ENTRIES: usize = 50;
/// The journal looks only at the newest rows of the audit log: `audit_log` has
/// no index on `resource`, and a migration for one is not worth it for a screen
/// that shows the last 50 entries. A bridge quiet for longer than this many
/// audit rows shows a shorter journal.
const JOURNAL_SCAN_ROWS: i64 = 200_000;
/// Longest value of a secret (a PEM private key fits many times over).
const MAX_SECRET_BYTES: usize = 64 * 1024;
/// The chart shows 24 hours in points of this length.
const HISTORY_BUCKET_MS: i64 = 15 * 60_000;

// -----------------------------------------------------------------------------
// Errors
// -----------------------------------------------------------------------------

fn refusal(code: ProtocolErrorCode, text: &str) -> ProtocolError {
    ProtocolError::new(code, text.to_string())
}

fn invalid(detail: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::bad_request(format!("bus.bridge_invalid: {detail}"))
}

fn not_found() -> ProtocolError {
    ProtocolError::not_found("bus.bridge_not_found")
}

fn map_store_error(e: BridgeStoreError) -> ProtocolError {
    match e {
        BridgeStoreError::Invalid(e) => invalid(e.0),
        BridgeStoreError::NameTaken => {
            refusal(ProtocolErrorCode::Conflict, "bus.bridge_name_taken")
        }
        BridgeStoreError::OrganizationDeleted(org_id) => refusal(
            ProtocolErrorCode::PolicyDenied,
            &format!("bus.organization_deleted: '{org_id}'"),
        ),
        BridgeStoreError::NotFound => not_found(),
        BridgeStoreError::Changed => refusal(ProtocolErrorCode::Conflict, "bus.bridge_changed"),
        BridgeStoreError::Immutable => {
            ProtocolError::bad_request("bus.bridge_immutable: name and kind cannot be changed")
        }
        BridgeStoreError::Db(m) => {
            tracing::warn!(error = %m, "tentabus bridge database error");
            ProtocolError::internal("bus.bridge_db_error")
        }
    }
}

fn actor<'a>(g: &'a Gate, ctx: &'a HandlerContext) -> Actor<'a> {
    Actor {
        user_id: Some(g.user_id.as_str()),
        node_id: Some(&ctx.state.local_node_id),
    }
}

// -----------------------------------------------------------------------------
// Wire <-> model
// -----------------------------------------------------------------------------

fn parse_object(label: &str, text: &str) -> Result<Map<String, Value>, ProtocolError> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(invalid(format!("'{label}' is not a JSON object"))),
    }
}

fn parse_value(label: &str, text: &str) -> Result<Value, ProtocolError> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|_| invalid(format!("'{label}' is not JSON")))
}

fn route_from_wire(w: &BusBridgeRouteWire) -> Result<BridgeRoute, ProtocolError> {
    let direction = match w.direction.as_str() {
        "out" => RouteDirection::Out,
        "in" => RouteDirection::In,
        _ => return Err(invalid("direction must be 'out' or 'in'")),
    };
    Ok(BridgeRoute {
        route_id: if w.route_id.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            w.route_id.clone()
        },
        direction,
        topic: w.topic.clone(),
        enabled: w.enabled,
        external: parse_value("external_json", &w.external_json)?,
        mapping: parse_value("mapping_json", &w.mapping_json)?,
        loop_guard: parse_value("loop_guard_json", &w.loop_guard_json)?,
        on_reject: parse_value("on_reject_json", &w.on_reject_json)?,
        created_at_ms: None,
    })
}

/// The wire configuration parsed, not yet checked against the rules of a saved
/// bridge (the connection test reports those as its `config` step).
fn build_config(
    w: &BusBridgeConfigWire,
    default_environment: &str,
) -> Result<BridgeConfig, ProtocolError> {
    let kind = BridgeKind::parse(&w.kind)
        .ok_or_else(|| invalid("kind must be kafka, mqtt, amqp or message_log"))?;
    let limits = if w.limits_json.trim().is_empty() {
        None
    } else {
        Some(parse_object("limits_json", &w.limits_json)?)
    };
    let config = BridgeConfig {
        name: w.name.clone(),
        kind,
        environment: if w.environment.is_empty() {
            default_environment.to_string()
        } else {
            w.environment.clone()
        },
        endpoint: parse_object("endpoint_json", &w.endpoint_json)?,
        tls: parse_object("tls_json", &w.tls_json)?,
        auth: parse_object("auth_json", &w.auth_json)?,
        limits,
        routes: w
            .routes
            .iter()
            .map(route_from_wire)
            .collect::<Result<_, _>>()?,
    };
    Ok(config)
}

fn config_from_wire(
    w: &BusBridgeConfigWire,
    default_environment: &str,
) -> Result<BridgeConfig, ProtocolError> {
    let config = build_config(w, default_environment)?;
    check_config(&config)?;
    Ok(config)
}

/// Everything refused when a configuration is saved: the model's rules, then
/// what the runtime would refuse later as `config_invalid` (the TLS section and
/// every route's mapping, loop guard and on-reject).
fn check_config(config: &BridgeConfig) -> Result<(), ProtocolError> {
    config.validate().map_err(|e| invalid(e.0))?;
    test_connection::check_semantics(config).map_err(|fault| match fault {
        test_connection::ConfigFault::Driver {
            field,
            code,
            message,
        } => invalid(format!("{field}: {message} ({code})")),
        other => refusal(ProtocolErrorCode::BadRequest, other.code()),
    })
}

/// A journal may not take a table under a name of the traffic statistics; one
/// that already writes to such a table keeps it (`journal::check_table_name`).
fn check_journal_table(
    config: &BridgeConfig,
    previous: Option<&BridgeConfig>,
) -> Result<(), ProtocolError> {
    journal::check_table_name(config, previous)
        .map_err(|e| invalid(format!("{}: {} ({})", e.field, e.message, e.code)))
}

fn json_text(map: &Map<String, Value>) -> String {
    if map.is_empty() {
        String::new()
    } else {
        Value::Object(map.clone()).to_string()
    }
}

fn value_text(value: &Value) -> String {
    if value.is_null() {
        String::new()
    } else {
        value.to_string()
    }
}

fn route_to_wire(route: &BridgeRoute) -> BusBridgeRouteWire {
    BusBridgeRouteWire {
        route_id: route.route_id.clone(),
        direction: match route.direction {
            RouteDirection::Out => "out",
            RouteDirection::In => "in",
        }
        .to_string(),
        topic: route.topic.clone(),
        enabled: route.enabled,
        external_json: value_text(&route.external),
        mapping_json: value_text(&route.mapping),
        loop_guard_json: value_text(&route.loop_guard),
        on_reject_json: value_text(&route.on_reject),
    }
}

fn config_to_wire(config: &BridgeConfig) -> BusBridgeConfigWire {
    BusBridgeConfigWire {
        name: config.name.clone(),
        kind: config.kind.as_str().to_string(),
        environment: config.environment.clone(),
        endpoint_json: json_text(&config.endpoint),
        tls_json: json_text(&config.tls),
        auth_json: json_text(&config.auth),
        limits_json: config.limits.as_ref().map(json_text).unwrap_or_default(),
        routes: config.routes.iter().map(route_to_wire).collect(),
    }
}

fn config_of_row(row: &DbBusBridge) -> Result<BridgeConfig, ProtocolError> {
    BridgeConfig::from_row(row).map_err(|e| {
        tracing::warn!(bridge = %row.bridge_id, error = %e, "stored bridge configuration is unreadable");
        ProtocolError::internal("bus.bridge_corrupt")
    })
}

/// Whether the connection of `config` is without TLS (`tls.mode` absent or
/// `off`). A journal in a file of the node has no connection at all, so it is
/// never "unencrypted" in the sense that needs a confirmation.
fn is_unencrypted(config: &BridgeConfig) -> bool {
    if supervisor::journal_is_local(config) {
        return false;
    }
    config.tls_off()
}

/// Refuses an unencrypted connection of a `prod` bridge the administrator has
/// not confirmed (and, for an update, only when the encryption is being
/// dropped: a confirmation that was given stands while nothing changes).
fn check_unencrypted_confirmed(
    config: &BridgeConfig,
    stored: Option<&BridgeConfig>,
    confirmed: bool,
) -> Result<bool, ProtocolError> {
    if !is_unencrypted(config) || config.environment != "prod" {
        return Ok(false);
    }
    if stored.is_some_and(|old| is_unencrypted(old) && old.environment == "prod") {
        return Ok(false);
    }
    if confirmed {
        Ok(true)
    } else {
        Err(refusal(
            ProtocolErrorCode::BadRequest,
            "bus.bridge_unencrypted_unconfirmed",
        ))
    }
}

// -----------------------------------------------------------------------------
// Rights of the bridge key
// -----------------------------------------------------------------------------

/// What the key of a bridge needs on each topic: an `out` route reads it, an
/// `in` route writes to it. Nothing else.
fn wanted_rights(routes: &[BridgeRoute]) -> BTreeSet<(String, &'static str)> {
    routes
        .iter()
        .map(|route| {
            (
                route.topic.clone(),
                match route.direction {
                    RouteDirection::Out => "read",
                    RouteDirection::In => "write",
                },
            )
        })
        .collect()
}

/// Makes the key's topic rights in this instance and organisation exactly what
/// `routes` need: grants what is missing, clears what no route needs (a right
/// somebody added by hand included: the rights of a bridge key are managed by
/// its routes only), bumps the ACL generation when anything moved, and audits
/// each change like any topic right (`bus.acl.set`). It reads the key's actual
/// rows, not a previous configuration, so it is idempotent and a later edit
/// repairs an earlier failure. Blocking.
fn reconcile_key_rights(
    ctx: &HandlerContext,
    g: &Gate,
    key_uid: &str,
    routes: &[BridgeRoute],
) -> Result<(), ProtocolError> {
    let db = &ctx.state.db;
    let instance = g.instance.as_str();
    let desired = wanted_rights(routes);
    let held: Vec<(String, String, String)> =
        resource_permissions::list_for_subject(db, "api_key", key_uid)
            .map_err(|e| db_err("resource_permissions::list_for_subject", e))?
            .into_iter()
            .filter(|r| r.resource_type == "topic")
            .filter_map(|r| {
                let parts = crate::sync::resource_id::decode_segments(&r.resource_id)?;
                let [i, o, topic] = parts[..] else {
                    return None;
                };
                (i == instance && o == g.org_id)
                    .then(|| (topic.to_string(), r.action.clone(), r.access_level.clone()))
            })
            .collect();
    let mut changed = false;
    let mut failure: Option<ProtocolError> = None;
    for (topic, action) in &desired {
        if held
            .iter()
            .any(|(t, a, level)| t == topic && a == action && level == "allow")
        {
            continue;
        }
        let resource_id =
            crate::services::bus_authorizer::topic_acl_resource_id(instance, &g.org_id, topic);
        let written = resource_permissions::set_topic_rule(
            db,
            &resource_id,
            "api_key",
            key_uid,
            action,
            "allow",
        )
        .map_err(|e| db_err("resource_permissions::set_topic_rule", e))?;
        if !written {
            failure.get_or_insert_with(|| {
                ProtocolError::not_found(format!("bus.topic_not_found: '{topic}'"))
            });
            continue;
        }
        audit_acl_set(ctx, &g.user_id, topic, "api_key", key_uid, action, "allow");
        changed = true;
    }
    for (topic, action, _) in &held {
        if desired
            .iter()
            .any(|(t, a)| t == topic && *a == action.as_str())
        {
            continue;
        }
        let resource_id =
            crate::services::bus_authorizer::topic_acl_resource_id(instance, &g.org_id, topic);
        resource_permissions::clear_with_action(
            db,
            "topic",
            &resource_id,
            "api_key",
            key_uid,
            action,
        )
        .map_err(|e| db_err("resource_permissions::clear_with_action", e))?;
        audit_acl_set(ctx, &g.user_id, topic, "api_key", key_uid, action, "clear");
        changed = true;
    }
    if changed {
        crate::services::bus_authorizer::bump_acl_generation();
    }
    failure.map_or(Ok(()), Err)
}

/// `reconcile_key_rights` off the async executor, for the config as committed.
async fn reconcile_after_commit(
    ctx: &HandlerContext,
    g: &Gate,
    row: &DbBusBridge,
) -> Result<(), ProtocolError> {
    let (ctx2, g2, key_uid) = (ctx.clone(), g.clone(), row.key_uid.clone());
    let routes = config_of_row(row)?.routes;
    run_blocking(move || reconcile_key_rights(&ctx2, &g2, &key_uid, &routes)).await
}

/// Every right a request adds - a `(topic, read|write)` pair of the new routes
/// that the old ones did not need, so a direction flip and an `in` route on a
/// topic that only had an `out` one count - needs the author to administer that
/// topic, and the topic to exist. Moving to a right already held asks nothing.
async fn require_new_rights(
    ctx: &HandlerContext,
    g: &Gate,
    old: &[BridgeRoute],
    new: &[BridgeRoute],
) -> Result<(), ProtocolError> {
    let held = wanted_rights(old);
    let added: BTreeSet<String> = wanted_rights(new)
        .into_iter()
        .filter(|pair| !held.contains(pair))
        .map(|(topic, _)| topic)
        .collect();
    for topic in added {
        let db = ctx.state.db.clone();
        let (instance, org, name) = (
            g.instance.as_str().to_string(),
            g.org_id.clone(),
            topic.clone(),
        );
        let exists = run_blocking(move || {
            topics::get_topic(&db, &instance, &org, &name)
                .map(|t| t.is_some())
                .map_err(super::map_bus_error)
        })
        .await?;
        if !exists {
            return Err(ProtocolError::not_found(format!(
                "bus.topic_not_found: '{topic}'"
            )));
        }
        require_topic_admin(ctx, g, &topic).await?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Message journal: the content mode of a route
// -----------------------------------------------------------------------------

/// The content mode of `route` in a bridge of `kind`: the one a journal route
/// names, `metadata` for a route that names none and for any other kind.
fn content_mode(kind: BridgeKind, route: &BridgeRoute) -> journal::ContentMode {
    if kind == BridgeKind::MessageLog {
        journal::ContentMode::of_route(&route.external)
    } else {
        journal::ContentMode::Metadata
    }
}

/// What a journal route writes, and from where: the topic it reads, the content
/// mode, and whether it is confirmed to store the full content of that topic
/// (decision 12). A change of any of the three is a new decision about the
/// content of a topic.
#[derive(Clone, Copy, PartialEq)]
struct RouteContent<'a> {
    topic: &'a str,
    mode: journal::ContentMode,
    full: bool,
}

fn route_content(kind: BridgeKind, route: &BridgeRoute) -> RouteContent<'_> {
    RouteContent {
        topic: &route.topic,
        mode: content_mode(kind, route),
        full: kind == BridgeKind::MessageLog
            && journal::store_full_content(&route.external, &route.topic),
    }
}

/// The routes of `new` with what each had under the same id in `old` (`None`:
/// the route is new).
fn route_changes<'a>(
    old: &'a [BridgeRoute],
    new: &'a BridgeConfig,
) -> impl Iterator<Item = (&'a BridgeRoute, Option<RouteContent<'a>>, RouteContent<'a>)> {
    new.routes.iter().map(|route| {
        let before = old
            .iter()
            .find(|r| r.route_id == route.route_id)
            .map(|r| route_content(new.kind, r));
        (route, before, route_content(new.kind, route))
    })
}

/// The content of a topic goes into a journal only through a read rule for the
/// key of the bridge that hides, masks or hashes at least one field (decision
/// 12): every route that turns the mode `content_masked` on, or takes its
/// confirmation "store the full content" away, is refused when the key has no
/// rule on the topic (or, for a bridge that has no key yet, no topic-wide
/// rule), or when the rule it has conceals nothing. With the confirmation the
/// rule may conceal nothing (and a topic with no rule at all is written as it
/// is); a key that is refused for the topic stays refused. A topic of binary
/// messages needs neither: its content is never written (decision 13). The bus
/// enforces the same at every read (`JournalRead`); this is the clear error at
/// the save.
async fn require_content_rules(
    ctx: &HandlerContext,
    g: &Gate,
    key_uid: Option<&str>,
    old: &[BridgeRoute],
    new: &BridgeConfig,
) -> Result<(), ProtocolError> {
    let checks: Vec<(String, bool)> = route_changes(old, new)
        .filter(|(_, before, after)| {
            after.mode == journal::ContentMode::ContentMasked && *before != Some(*after)
        })
        .map(|(_, _, after)| (after.topic.to_string(), after.full))
        .collect();
    if checks.is_empty() {
        return Ok(());
    }
    let (db, instance, org, key) = (
        ctx.state.db.clone(),
        g.instance.as_str().to_string(),
        g.org_id.clone(),
        key_uid.map(str::to_string),
    );
    run_blocking(move || {
        for (topic, confirmed) in checks {
            match content_rule(&db, &instance, &org, &topic, key.as_deref())? {
                ContentRule::Ok | ContentRule::Binary => {}
                ContentRule::NeedsRule | ContentRule::ConcealsNothing if confirmed => {}
                ContentRule::NeedsRule | ContentRule::KeyRefused => {
                    return Err(ProtocolError::bad_request(format!(
                        "bus.bridge_content_needs_rule: topic '{topic}' has no read rule \
                         (hide, mask or hash) for the key of this bridge"
                    )));
                }
                ContentRule::ConcealsNothing => {
                    return Err(ProtocolError::bad_request(format!(
                        "bus.bridge_content_conceals_nothing: the read rule of the key of \
                         this bridge on topic '{topic}' hides, masks and hashes nothing; \
                         confirm that the route stores the full content"
                    )));
                }
            }
        }
        Ok(())
    })
    .await
}

/// Whether the content of a topic may go into a journal for one bridge key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContentRule {
    /// A read rule conceals at least one field.
    Ok,
    /// Binary messages: their content is never written.
    Binary,
    /// No rule for this key; the confirmation "store the full content" allows it.
    NeedsRule,
    /// Rules on the topic, none this key can use: refused even with the
    /// confirmation.
    KeyRefused,
    /// The rule conceals nothing; the confirmation allows it.
    ConcealsNothing,
}

impl ContentRule {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            ContentRule::Ok => "ok",
            ContentRule::Binary => "binary",
            ContentRule::NeedsRule => "needs_rule",
            ContentRule::KeyRefused => "key_refused",
            ContentRule::ConcealsNothing => "conceals_nothing",
        }
    }
}

/// The verdict on `topic` for the key of a bridge (`None`: the bridge has no key
/// yet, so only a topic-wide rule counts). Blocking: reads the database.
pub(super) fn content_rule(
    db: &crate::db::DbPool,
    instance: &str,
    org: &str,
    topic: &str,
    key_uid: Option<&str>,
) -> Result<ContentRule, ProtocolError> {
    let (content_type, schema_id) = match bus::topics::get_topic(db, instance, org, topic) {
        Ok(Some(cfg)) => (cfg.content_type, cfg.schema_id),
        Ok(None) => (String::new(), None),
        Err(e) => return Err(super::map_bus_error(e)),
    };
    match bus::field_policies::topic_kind(db, instance, org, &content_type, schema_id.as_deref()) {
        Ok(
            bus::field_policies::TopicKind::Binary { .. }
            | bus::field_policies::TopicKind::BinaryUnbound,
        ) => return Ok(ContentRule::Binary),
        Ok(bus::field_policies::TopicKind::Text(_)) => {}
        Err(e) => return Err(super::map_bus_error(e)),
    }
    let subject = match key_uid {
        Some(key) => {
            bus::field_policies::PolicySubject::Actor(crate::auth::actor::ActorKind::ApiKey, key)
        }
        None => bus::field_policies::PolicySubject::Any,
    };
    match bus::field_policies::resolve(
        db,
        instance,
        org,
        topic,
        subject,
        bus::field_policies::Direction::Read,
    ) {
        Ok(Some(policy)) => {
            let conceals = bus::field_policies::conceals_anything(
                db,
                instance,
                org,
                &content_type,
                schema_id.as_deref(),
                &policy,
            )
            .map_err(super::map_bus_error)?;
            Ok(if conceals {
                ContentRule::Ok
            } else {
                ContentRule::ConcealsNothing
            })
        }
        Ok(None) => Ok(ContentRule::NeedsRule),
        Err(bus::BusServiceError::KeyNeedsTopicWideRule { .. }) => Ok(ContentRule::KeyRefused),
        Err(e) => Err(super::map_bus_error(e)),
    }
}

/// The audit rows of every change of what a journal route writes:
/// `bus.bridge.content_mode` when the mode changes or a route in the content
/// mode is moved to another topic, and `bus.bridge.full_content_confirmed` /
/// `_withdrawn` for the confirmation "store the full content" (decision 12),
/// which is for one topic. A move adds `previous_topic`. The store writes them
/// in the transaction of the change: a change is never stored without them.
fn content_audits(old: &[BridgeRoute], new: &BridgeConfig) -> Vec<(String, String)> {
    let mut changes: Vec<(String, String)> = Vec::new();
    for (route, before, after) in route_changes(old, new) {
        let before = before.unwrap_or(RouteContent {
            topic: after.topic,
            mode: journal::ContentMode::Metadata,
            full: false,
        });
        let moved = before.topic != after.topic;
        let facts = |topic: &str| {
            let previous = if moved {
                format!(" previous_topic={}", before.topic)
            } else {
                String::new()
            };
            format!(
                "bridge={} route={} topic={topic}{previous}",
                new.name, route.route_id
            )
        };
        if before.mode != after.mode || (moved && after.mode == journal::ContentMode::ContentMasked)
        {
            changes.push((
                "bus.bridge.content_mode".to_string(),
                format!(
                    "{} from={} to={}",
                    facts(after.topic),
                    before.mode.as_str(),
                    after.mode.as_str()
                ),
            ));
        }
        if after.full && (!before.full || moved) {
            changes.push((
                "bus.bridge.full_content_confirmed".to_string(),
                facts(after.topic),
            ));
        } else if before.full && !after.full {
            changes.push((
                "bus.bridge.full_content_withdrawn".to_string(),
                facts(before.topic),
            ));
        }
    }
    changes
}

// -----------------------------------------------------------------------------
// S4: every node must know bridges before one is created
// -----------------------------------------------------------------------------

/// The nodes that do not vouch for bridge support, or are not known to. The
/// signal is the `bus_features` bit `BUS_FEATURE_BRIDGES` the replication
/// handshake carries: set by exactly the builds that know the `core.bus_bridge`
/// ledger resource and refuse to rotate or delete a bridge key. The bridge row
/// and its key reach every node of the mesh that hosts the instance, whether or
/// not it holds a partition of this organisation, so the nodes asked are the
/// union of the trusted mesh peers, the replica holders of the instance and of
/// this organisation. A node that answers that it hosts no such instance is no
/// member and does not count (`NotAMember`). A node that answers without the
/// bit is `lacks_bridge_support` (for a journal also one without
/// `BUS_FEATURE_MESSAGE_LOG`, which only builds with migration 222 set:
/// `lacks_message_log_support`); one that does not answer within `probe` is
/// `not_answering` (a zero `probe` asks nobody: `unchecked`, which only the
/// list shows - creating always probes); when the peer list cannot be read at
/// all the answer is one `membership_unknown` blocker: fail closed. With no
/// replication (a single node) the node itself is all there is, and it knows.
pub(super) fn bridge_blockers(
    svc: &BusService,
    db: &crate::db::DbPool,
    org_id: &str,
    probe: Duration,
) -> Vec<BusBridgeBlockerWire> {
    blockers_for(svc, db, org_id, probe, None)
}

/// `bridge_blockers` for a bridge of `kind`. A journal (`message_log`) needs
/// more than bridges: a node of a build before migration 222 knows bridges, but
/// its CHECK of `bus_bridges.kind` refuses the row of a journal that the ledger
/// replicates to it, so every node must also advertise
/// `BUS_FEATURE_MESSAGE_LOG` (`lacks_message_log_support`).
fn blockers_for(
    svc: &BusService,
    db: &crate::db::DbPool,
    org_id: &str,
    probe: Duration,
    kind: Option<BridgeKind>,
) -> Vec<BusBridgeBlockerWire> {
    let Some(coordinator) = svc.replication() else {
        return Vec::new();
    };
    let mut nodes: BTreeMap<String, String> = BTreeMap::new();
    match repository::list_trusted_nodes(db) {
        Ok(trusted) => {
            for node in trusted {
                nodes.insert(node.node_id, node.hostname);
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "bridge S4: the trusted nodes cannot be listed");
            return vec![BusBridgeBlockerWire {
                node_id: String::new(),
                node_label: String::new(),
                reason: "membership_unknown".to_string(),
            }];
        }
    }
    for node in coordinator.snapshot(org_id, None).nodes {
        nodes.entry(node.node_id).or_insert(node.label);
    }
    match coordinator.instance_assignments() {
        Ok(assignments) => {
            for a in assignments {
                for id in a.replicas.into_iter().chain([a.leader_node_id]) {
                    nodes.entry(id).or_default();
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "bridge S4: the instance assignments cannot be read");
            return vec![BusBridgeBlockerWire {
                node_id: String::new(),
                node_label: String::new(),
                reason: "membership_unknown".to_string(),
            }];
        }
    }
    nodes.remove("");
    let ids: Vec<String> = nodes.keys().cloned().collect();
    let answers = coordinator.node_bridge_support(&ids, probe);
    // Asked after bridges: the answer of a node comes from what it announced
    // once, so the second question costs no round trip.
    let log_answers = (kind == Some(BridgeKind::MessageLog)).then(|| {
        coordinator.node_feature_support(
            &ids,
            probe,
            bus::replication::frames::BUS_FEATURE_MESSAGE_LOG,
        )
    });
    ids.into_iter()
        .zip(answers)
        .enumerate()
        .filter_map(|(index, (node_id, answer))| {
            let reason = match answer {
                bus::NodeForwarding::NotAMember => return None,
                bus::NodeForwarding::Capable => {
                    match log_answers.as_ref().and_then(|a| a.get(index)) {
                        Some(bus::NodeForwarding::Lacking) => "lacks_message_log_support",
                        Some(bus::NodeForwarding::Unknown) if probe.is_zero() => "unchecked",
                        Some(bus::NodeForwarding::Unknown) => "not_answering",
                        _ => return None,
                    }
                }
                bus::NodeForwarding::Lacking => "lacks_bridge_support",
                bus::NodeForwarding::Unknown if probe.is_zero() => "unchecked",
                bus::NodeForwarding::Unknown => "not_answering",
            };
            let label = nodes.get(&node_id).cloned().unwrap_or_default();
            Some(BusBridgeBlockerWire {
                node_label: if label.is_empty() {
                    node_id.clone()
                } else {
                    label
                },
                node_id,
                reason: reason.to_string(),
            })
        })
        .collect()
}

/// S4: refuses while any node lacks bridge support or is not vouched for,
/// naming each node and why as `bus.bridge_nodes_not_ready: <node>=<reason>,...`.
pub(super) fn require_nodes_ready(
    svc: &BusService,
    db: &crate::db::DbPool,
    org_id: &str,
    probe: Duration,
    kind: BridgeKind,
) -> Result<(), ProtocolError> {
    let blockers = blockers_for(svc, db, org_id, probe, Some(kind));
    if blockers.is_empty() {
        return Ok(());
    }
    let list = blockers
        .iter()
        .map(|b| format!("{}={}", b.node_id, b.reason))
        .collect::<Vec<_>>()
        .join(",");
    Err(ProtocolError::new(
        ProtocolErrorCode::Conflict,
        format!("bus.bridge_nodes_not_ready: {list}"),
    ))
}

// -----------------------------------------------------------------------------
// Move the read position
// -----------------------------------------------------------------------------

fn move_refusal(e: MoveError) -> ProtocolError {
    match e {
        MoveError::NotFound => not_found(),
        MoveError::RouteNotFound => ProtocolError::not_found("bus.bridge_route_not_found"),
        MoveError::Invalid(detail) => invalid(detail),
        // The source could not be asked, so nothing was moved; the code that
        // follows says why (a stable token, never the server's text).
        MoveError::Unreachable(code) => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.bridge_cursor_unreachable: {code}"),
        ),
        MoveError::CursorUnavailable(detail) => {
            tracing::warn!(error = %detail, "bridge cursor topic unavailable for a move");
            ProtocolError::new(
                ProtocolErrorCode::NotAvailable,
                "bus.bridge_cursor_unavailable",
            )
        }
        // Another move of the route won at the same time: ask again.
        MoveError::Conflict => {
            ProtocolError::new(ProtocolErrorCode::Conflict, "bus.bridge_cursor_conflict")
        }
        MoveError::Internal(detail) => {
            tracing::warn!(error = %detail, "bridge read position move failed");
            ProtocolError::internal("bus.bridge_cursor_failed")
        }
    }
}

/// Moves the read position of an in route of a Kafka bridge (all of its
/// partitions) and audits it as `bus.bridge.cursor_reset`; with `preview` it
/// only asks the source where the position would go and writes nothing. The running route
/// takes the new position up within a few seconds, on whichever node it runs.
pub(super) async fn bridge_cursor_reset_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    route_id: String,
    to: String,
    at_ms: Option<i64>,
    preview: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let target = match to.as_str() {
        "earliest" => ResetTo::Earliest,
        "latest" => ResetTo::Latest,
        "timestamp" => ResetTo::Timestamp(
            at_ms.ok_or_else(|| invalid("a move to a time needs the time (at_ms)"))?,
        ),
        _ => return Err(invalid("to must be 'earliest', 'latest' or 'timestamp'")),
    };
    // What the cluster says of the bridge: a route that reads under an epoch
    // the move has to go above, and a bridge whose login was refused (a move
    // asks the source to log in too, and repeated refusals can lock the
    // account).
    let (ctx2, g2, bridge2, route2) = (ctx.clone(), g.clone(), bridge_id.clone(), route_id.clone());
    let (epoch_floor, refused) = run_blocking(move || {
        let reporters = expected_reporters(&ctx2, &g2);
        let read = read_status(&ctx2.state.db, &g2.svc, &g2.org_id, reporters);
        let mut floor = 0;
        let mut refused = false;
        for snapshot in read.snapshots.iter().filter(|s| s.bridge_id == bridge2) {
            refused |= snapshot.state == status::BridgeState::AccessRefused;
            for route in snapshot.routes.iter().filter(|r| r.route_id == route2) {
                floor = floor.max(route.session_epoch);
            }
        }
        Ok((floor, refused))
    })
    .await?;
    if refused {
        return Err(ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            "bus.bridge_cursor_access_refused",
        ));
    }
    let request = MoveRequest {
        org_id: &g.org_id,
        bridge_id: &bridge_id,
        route_id: &route_id,
        to: target,
        user_id: &g.user_id,
        node_id: &ctx.state.local_node_id,
        epoch_floor,
    };
    let (cipher, factory) = (&ctx.state.settings_cipher, supervisor::driver_factory());
    let moved = if preview {
        cursor_reset::preview_read_position(&g.svc, cipher, factory, request).await
    } else {
        cursor_reset::move_read_position(&g.svc, cipher, factory, request).await
    }
    .map_err(move_refusal)?;
    Ok(BusPayload::BridgeCursorResetResponse {
        route_id,
        epoch: moved.epoch,
        positions: moved.positions.iter().map(source_position_wire).collect(),
        previous: moved.previous.iter().map(source_position_wire).collect(),
    })
}

// -----------------------------------------------------------------------------
// Status
// -----------------------------------------------------------------------------

struct StatusRead {
    /// The newest snapshot per `(bridge, node)`.
    snapshots: Vec<BridgeSnapshot>,
    /// `false` when the status topic could not be read here.
    complete: bool,
}

/// How many `(bridge, node)` pairs report into the status topic of the
/// organisation: the window of a status read scales with it. Blocking.
fn expected_reporters(ctx: &HandlerContext, g: &Gate) -> usize {
    let bridges = store::list(&ctx.state.db, g.instance.as_str(), &g.org_id).map_or(0, |r| r.len());
    let nodes = repository::list_trusted_nodes(&ctx.state.db).map_or(0, |n| n.len()) + 1;
    bridges.saturating_mul(nodes)
}

/// What every node last said about its bridges: the records of
/// `__bus.bridge-status` as this node holds them, with the live snapshot of
/// this node's own supervisor in place of the record it published a few
/// seconds ago.
fn read_status(
    db: &crate::db::DbPool,
    svc: &Arc<BusService>,
    org_id: &str,
    reporters: usize,
) -> StatusRead {
    let mut newest: HashMap<(String, String), BridgeSnapshot> = HashMap::new();
    let mut complete = true;
    match svc.read_bridge_status(org_id, reporters) {
        Ok(records) => {
            for (_, payload) in records {
                let Ok(snapshot) = serde_json::from_slice::<BridgeSnapshot>(&payload) else {
                    continue;
                };
                let key = (snapshot.bridge_id.clone(), snapshot.node_id.clone());
                if newest
                    .get(&key)
                    .is_none_or(|held| held.ts_ms <= snapshot.ts_ms)
                {
                    newest.insert(key, snapshot);
                }
            }
        }
        Err(e) => {
            tracing::debug!(error = %e, "bridge status topic not read");
            complete = false;
        }
    }
    // What each node says of its own bridges now. The topic holds a record per
    // node only while the node that leads it is up, so a snapshot a node gives
    // here replaces the record; a node that does not answer keeps its last one.
    let peers = svc.peer_bridge_snapshots(db, org_id);
    // A node that did not answer keeps its last record: the read says it is not
    // the whole picture.
    complete &= peers.missing.is_empty();
    for snapshot in peers.snapshots {
        newest.insert(
            (snapshot.bridge_id.clone(), snapshot.node_id.clone()),
            snapshot,
        );
    }
    for (org, snapshot) in supervisor::local_snapshots(svc.instance_id()) {
        if org == org_id {
            newest.insert(
                (snapshot.bridge_id.clone(), snapshot.node_id.clone()),
                snapshot,
            );
        }
    }
    StatusRead {
        snapshots: newest.into_values().collect(),
        complete,
    }
}

fn error_wire(error: &status::LastError, route_id: &str) -> BusBridgeErrorWire {
    BusBridgeErrorWire {
        code: error.code.clone(),
        text: error.text.clone(),
        ms: error.ms,
        route_id: route_id.to_string(),
    }
}

/// The display names of the users who moved a read position, for the routes
/// of `snapshots`. Blocking.
fn reset_labels<'a>(
    ctx: &HandlerContext,
    g: &Gate,
    snapshots: impl Iterator<Item = &'a BridgeSnapshot>,
) -> Result<SubjectLabels, ProtocolError> {
    let users: Vec<String> = snapshots
        .flat_map(|s| s.routes.iter())
        .filter_map(|r| r.cursor_reset.as_ref().map(|reset| reset.user_id.clone()))
        .collect();
    SubjectLabels::resolve(&ctx.state.db, &g.org_id, &[], &users)
}

fn source_position_wire(position: &SourcePosition) -> BusBridgeSourcePositionWire {
    BusBridgeSourcePositionWire {
        topic: position.topic.clone(),
        partition: position.partition,
        next_offset: position.next_offset,
        high_watermark: position.high_watermark,
        last_ts_ms: position.last_ts_ms,
    }
}

fn node_status_wire(
    ctx: &HandlerContext,
    snapshot: &BridgeSnapshot,
    now: i64,
    labels: &SubjectLabels,
) -> BusBridgeNodeStatusWire {
    let local = ctx.state.local_node_id.as_ref();
    let is_local = snapshot.node_id == local || snapshot.node_id == "local";
    let (detail_code, detail) = status::split_detail(snapshot.detail.as_deref());
    BusBridgeNodeStatusWire {
        node_label: super::super::app_route::node_display_name_in(
            &ctx.state,
            if is_local { local } else { &snapshot.node_id },
        ),
        node_id: snapshot.node_id.clone(),
        is_local,
        ts_ms: snapshot.ts_ms,
        stale: now.saturating_sub(snapshot.ts_ms) > STALE_AFTER_MS,
        generation: snapshot.generation,
        state: snapshot.state.as_str().to_string(),
        since_ms: snapshot.since_ms,
        detail,
        detail_code,
        cert_expires_ms: snapshot.cert_expires_ms,
        routes: snapshot
            .routes
            .iter()
            .map(|r| {
                let (detail_code, detail) = status::split_detail(r.detail.as_deref());
                BusBridgeRouteStatusWire {
                    route_id: r.route_id.clone(),
                    direction: r.direction.clone(),
                    topic: r.topic.clone(),
                    state: r.state.as_str().to_string(),
                    since_ms: r.since_ms,
                    detail,
                    detail_code,
                    lag: r.lag,
                    msgs: r.msgs,
                    bytes: r.bytes,
                    errors: r.errors,
                    rejected: r.rejected,
                    dropped: r.dropped,
                    loop_dropped: r.loop_dropped,
                    gap_msgs: r.gap_msgs,
                    inflight_bytes: r.inflight_bytes,
                    last_ok_ms: r.last_ok_ms,
                    last_error: r.last_error.as_ref().map(|e| error_wire(e, &r.route_id)),
                    source_positions: r
                        .source_positions
                        .iter()
                        .map(source_position_wire)
                        .collect(),
                    cursor_reset: r
                        .cursor_reset
                        .as_ref()
                        .map(|reset| BusBridgeCursorResetWire {
                            at_ms: reset.at_ms,
                            user_label: labels.actor(&reset.user_id).unwrap_or_default(),
                            to: reset.to.clone(),
                        }),
                    deduplicated: r.deduplicated,
                    fenced: r.fenced,
                }
            })
            .collect(),
        protocol: snapshot.protocol.clone(),
    }
}

/// Which state tells a person the most when nodes disagree: a refusal over a
/// reconnect over a quiet node.
fn urgency(state: BridgeState) -> u8 {
    match state {
        BridgeState::AccessRefused => 10,
        BridgeState::KeyDisabled | BridgeState::KeyMissing => 9,
        BridgeState::ConfigInvalid | BridgeState::DriverUnavailable => 8,
        BridgeState::EnvironmentMismatch => 7,
        BridgeState::Reconnecting => 6,
        BridgeState::WaitingForReplication => 5,
        BridgeState::PausedByAdmin => 4,
        BridgeState::Running => 3,
        BridgeState::BridgeDisabled => 2,
        BridgeState::Idle => 1,
    }
}

fn is_hosting(state: BridgeState) -> bool {
    matches!(
        state,
        BridgeState::Running
            | BridgeState::Reconnecting
            | BridgeState::AccessRefused
            | BridgeState::PausedByAdmin
    )
}

fn hosts_of(config: &BridgeConfig) -> (String, u32) {
    match supervisor::parse_hosts(&config.endpoint) {
        Ok(hosts) if !hosts.is_empty() => (
            format!("{}:{}", hosts[0].0, hosts[0].1),
            u32::try_from(hosts.len() - 1).unwrap_or(u32::MAX),
        ),
        _ => (String::new(), 0),
    }
}

fn summary_of(
    row: &DbBusBridge,
    snapshots: &[&BridgeSnapshot],
    now: i64,
    labels: &SubjectLabels,
) -> BusBridgeSummaryWire {
    let config = BridgeConfig::from_row(row).ok();
    let (address, extra_hosts) = config.as_ref().map(hosts_of).unwrap_or_default();
    let tls_mode = config
        .as_ref()
        .and_then(|c| {
            c.tls
                .get("mode")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "off".to_string());
    let (routes_out, routes_in) = config.as_ref().map_or((0, 0), |c| {
        let out = c
            .routes
            .iter()
            .filter(|r| r.direction == RouteDirection::Out)
            .count();
        (
            u32::try_from(out).unwrap_or(u32::MAX),
            u32::try_from(c.routes.len() - out).unwrap_or(u32::MAX),
        )
    });
    let fresh: Vec<&&BridgeSnapshot> = snapshots
        .iter()
        .filter(|s| now.saturating_sub(s.ts_ms) <= STALE_AFTER_MS)
        .collect();
    let top = fresh.iter().max_by_key(|s| urgency(s.state));
    let (state, state_since_ms, raw_detail) = match top {
        Some(s) => (s.state.as_str().to_string(), s.since_ms, s.detail.clone()),
        None if !row.enabled => (
            BridgeState::BridgeDisabled.as_str().to_string(),
            row.updated_at_ms,
            None,
        ),
        None => ("no_report".to_string(), row.updated_at_ms, None),
    };
    let (state_detail_code, state_detail) = status::split_detail(raw_detail.as_deref());
    let mut last_error: Option<BusBridgeErrorWire> = None;
    for snapshot in &fresh {
        for route in &snapshot.routes {
            if let Some(error) = &route.last_error {
                if last_error.as_ref().is_none_or(|held| held.ms < error.ms) {
                    last_error = Some(error_wire(error, &route.route_id));
                }
            }
        }
    }
    BusBridgeSummaryWire {
        bridge_id: row.bridge_id.clone(),
        name: row.name.clone(),
        kind: row.kind.clone(),
        environment: row.environment.clone(),
        enabled: row.enabled,
        key_uid: row.key_uid.clone(),
        address,
        extra_hosts,
        tls_mode,
        routes_out,
        routes_in,
        state,
        state_since_ms,
        state_detail,
        hosting_nodes: u32::try_from(fresh.iter().filter(|s| is_hosting(s.state)).count())
            .unwrap_or(u32::MAX),
        lag_total: fresh
            .iter()
            .flat_map(|s| s.routes.iter())
            .map(|r| r.lag)
            .sum(),
        msgs_total: fresh
            .iter()
            .flat_map(|s| s.routes.iter())
            .map(|r| r.msgs)
            .sum(),
        reported_at_ms: fresh.iter().map(|s| s.ts_ms).max().unwrap_or(0),
        last_error,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        created_by_label: row.created_by.as_deref().and_then(|a| labels.actor(a)),
        state_detail_code,
    }
}

// -----------------------------------------------------------------------------
// Detail
// -----------------------------------------------------------------------------

fn load_row(ctx: &HandlerContext, g: &Gate, bridge_id: &str) -> Result<DbBusBridge, ProtocolError> {
    store::get(&ctx.state.db, g.instance.as_str(), &g.org_id, bridge_id)
        .map_err(map_store_error)?
        .ok_or_else(not_found)
}

fn secrets_wire(
    ctx: &HandlerContext,
    g: &Gate,
    bridge_id: &str,
) -> Result<Vec<BusBridgeSecretWire>, ProtocolError> {
    let meta = store::secret_meta(&ctx.state.db, g.instance.as_str(), &g.org_id, bridge_id)
        .map_err(map_store_error)?;
    let actors: Vec<String> = meta.iter().filter_map(|m| m.set_by.clone()).collect();
    let labels = SubjectLabels::resolve(&ctx.state.db, &g.org_id, &[], &actors)?;
    Ok(meta
        .into_iter()
        .map(|m| BusBridgeSecretWire {
            set_by_label: m.set_by.as_deref().and_then(|a| labels.actor(a)),
            name: m.name,
            set_at_ms: m.set_at_ms,
            set_by: m.set_by,
        })
        .collect())
}

/// The whole bridge as the detail screen needs it. Blocking.
fn detail_of(
    ctx: &HandlerContext,
    g: &Gate,
    row: &DbBusBridge,
) -> Result<BusBridgeDetailWire, ProtocolError> {
    let config = config_of_row(row)?;
    let key_active = repository::get_api_key_by_uid(&ctx.state.db, &row.key_uid)
        .map_err(|e| db_err("get_api_key_by_uid", e))?
        .is_some_and(|k| k.is_active);
    let read = read_status(&ctx.state.db, &g.svc, &g.org_id, expected_reporters(ctx, g));
    let now = bus::now_ms();
    let own = || {
        read.snapshots
            .iter()
            .filter(|s| s.bridge_id == row.bridge_id)
    };
    let reset_names = reset_labels(ctx, g, own())?;
    let mut status: Vec<BusBridgeNodeStatusWire> = own()
        .map(|s| node_status_wire(ctx, s, now, &reset_names))
        .collect();
    status.sort_by(|a, b| (!a.is_local, &a.node_id).cmp(&(!b.is_local, &b.node_id)));
    let labels = SubjectLabels::resolve(
        &ctx.state.db,
        &g.org_id,
        &[],
        &row.created_by.iter().cloned().collect::<Vec<_>>(),
    )?;
    Ok(BusBridgeDetailWire {
        bridge_id: row.bridge_id.clone(),
        enabled: row.enabled,
        config: config_to_wire(&config),
        key_uid: row.key_uid.clone(),
        key_active,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        generation: row.generation,
        created_by_label: row.created_by.as_deref().and_then(|a| labels.actor(a)),
        secret_names: SECRET_NAMES.iter().map(|n| (*n).to_string()).collect(),
        secrets: secrets_wire(ctx, g, &row.bridge_id)?,
        status,
        status_complete: read.complete,
    })
}

async fn detail_response(
    ctx: &HandlerContext,
    g: &Gate,
    bridge_id: String,
) -> Result<BusBridgeDetailWire, ProtocolError> {
    let (ctx2, g2, bridge2) = (ctx.clone(), g.clone(), bridge_id.clone());
    let mut detail = run_blocking(move || {
        let row = load_row(&ctx2, &g2, &bridge2)?;
        detail_of(&ctx2, &g2, &row)
    })
    .await?;
    saved_positions(ctx, g, &bridge_id, &mut detail.status).await;
    Ok(detail)
}

/// A Kafka in route with no live session on any node (the bridge is paused,
/// its login was refused, the broker is down, the node just started) has no
/// positions of its own to report, or only the ones from before it stopped.
/// What the cursor topic holds is where the route really stands, and it is
/// what a move leaves behind, so the status shows that: the partitions and
/// the time of the last message read, with the end of each partition unknown
/// (`high_watermark` -1), and who moved it last. The stale positions of the
/// pump are kept when they still name the same places as the cursor, since
/// they know the end of each partition as it was last seen. Best effort: a
/// cursor that cannot be read leaves the status as it was.
async fn saved_positions(
    ctx: &HandlerContext,
    g: &Gate,
    bridge_id: &str,
    status: &mut [BusBridgeNodeStatusWire],
) {
    let (ctx2, g2, bridge2) = (ctx.clone(), g.clone(), bridge_id.to_string());
    let Ok(Some((created_at, routes))) = run_blocking(move || {
        let row = load_row(&ctx2, &g2, &bridge2)?;
        let config = config_of_row(&row)?;
        if config.kind != BridgeKind::Kafka {
            return Ok(None);
        }
        let created: HashMap<String, i64> = config
            .routes
            .iter()
            .filter(|r| r.direction == RouteDirection::In)
            .map(|r| {
                (
                    r.route_id.clone(),
                    r.created_at_ms.unwrap_or(row.created_at_ms),
                )
            })
            .collect();
        let routes: Vec<String> = created.keys().cloned().collect();
        Ok(Some((created, routes)))
    })
    .await
    else {
        return;
    };
    let live = |route_id: &str| {
        status
            .iter()
            .flat_map(|n| n.routes.iter())
            .any(|r| r.route_id == route_id && r.state == "running")
    };
    let idle: Vec<String> = routes.into_iter().filter(|id| !live(id)).collect();
    if idle.is_empty() {
        return;
    }
    let cursors = BusCursorStore::new(
        g.svc.clone(),
        g.org_id.clone(),
        bridge_id.to_string(),
        created_at,
    );
    for route_id in idle {
        let Ok(Loaded::Saved(record)) = cursors.load(&route_id).await else {
            continue;
        };
        let moved_by = record.reset.as_ref().map(|reset| reset.user_id.clone());
        let (ctx2, g2) = (ctx.clone(), g.clone());
        let label = match moved_by {
            Some(user) => run_blocking(move || {
                SubjectLabels::resolve(&ctx2.state.db, &g2.org_id, &[], &[user.clone()])
                    .map(|labels| labels.actor(&user).unwrap_or_default())
            })
            .await
            .unwrap_or_default(),
            None => String::new(),
        };
        for node in status.iter_mut() {
            for route in node.routes.iter_mut().filter(|r| r.route_id == route_id) {
                let same = route.source_positions.len() == record.positions.len()
                    && record.positions.iter().all(|saved| {
                        route.source_positions.iter().any(|shown| {
                            shown.topic == saved.topic
                                && shown.partition == saved.partition
                                && shown.next_offset == saved.next_offset
                        })
                    });
                if !same {
                    route.source_positions = record
                        .positions
                        .iter()
                        .map(|p| BusBridgeSourcePositionWire {
                            topic: p.topic.clone(),
                            partition: p.partition,
                            next_offset: p.next_offset,
                            high_watermark: -1,
                            last_ts_ms: p.last_ts_ms,
                        })
                        .collect();
                }
                if let Some(reset) = &record.reset {
                    if route
                        .cursor_reset
                        .as_ref()
                        .is_none_or(|shown| shown.at_ms < reset.at_ms)
                    {
                        route.cursor_reset = Some(BusBridgeCursorResetWire {
                            at_ms: reset.at_ms,
                            user_label: label.clone(),
                            to: reset.to.clone(),
                        });
                    }
                }
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Handlers
// -----------------------------------------------------------------------------

pub(super) async fn bridge_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2) = (ctx.clone(), g.clone());
    run_blocking(move || {
        let rows = store::list(&ctx2.state.db, g2.instance.as_str(), &g2.org_id)
            .map_err(map_store_error)?;
        let read = read_status(
            &ctx2.state.db,
            &g2.svc,
            &g2.org_id,
            rows.len()
                * (repository::list_trusted_nodes(&ctx2.state.db).map_or(0, |n| n.len()) + 1),
        );
        let actors: Vec<String> = rows.iter().filter_map(|r| r.created_by.clone()).collect();
        let labels = SubjectLabels::resolve(&ctx2.state.db, &g2.org_id, &[], &actors)?;
        let now = bus::now_ms();
        let bridges = rows
            .iter()
            .map(|row| {
                let own: Vec<&BridgeSnapshot> = read
                    .snapshots
                    .iter()
                    .filter(|s| s.bridge_id == row.bridge_id)
                    .collect();
                summary_of(row, &own, now, &labels)
            })
            .collect();
        Ok(BusPayload::BridgeListResponse {
            bridges,
            blockers: bridge_blockers(&g2.svc, &ctx2.state.db, &g2.org_id, Duration::ZERO),
            status_complete: read.complete,
        })
    })
    .await
}

pub(super) async fn bridge_get_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    Ok(BusPayload::BridgeGetResponse {
        bridge: detail_response(ctx, &g, bridge_id).await?,
    })
}

/// The audit row of the confirmation "connect unencrypted" of a `prod` bridge,
/// or of the allowance a PostgreSQL journal needs to connect without TLS in
/// any environment (`journal::allows_unencrypted`, given now: `newly_allowed`),
/// stored with the change it confirms. One row when the change does both.
fn unencrypted_audit(
    config: &BridgeConfig,
    confirmed: bool,
    newly_allowed: bool,
) -> Option<(String, String)> {
    (confirmed || newly_allowed).then(|| {
        (
            "bus.bridge.unencrypted_confirmed".to_string(),
            format!("name={} environment={}", config.name, config.environment),
        )
    })
}

pub(super) async fn bridge_create_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    wire: BusBridgeConfigWire,
    confirm_unencrypted: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let db = ctx.state.db.clone();
    let default_environment = run_blocking(move || {
        Ok(crate::services::environment::get_node_environment(&db)
            .as_str()
            .to_string())
    })
    .await?;
    let config = config_from_wire(&wire, &default_environment)?;
    check_journal_table(&config, None)?;
    let confirmed = check_unencrypted_confirmed(&config, None, confirm_unencrypted)?;
    require_new_rights(ctx, &g, &[], &config.routes).await?;
    require_content_rules(ctx, &g, None, &[], &config).await?;

    // S4: not before every node that receives the bridge knows bridges.
    let (svc, db, org) = (g.svc.clone(), ctx.state.db.clone(), g.org_id.clone());
    let kind = config.kind;
    run_blocking(move || require_nodes_ready(&svc, &db, &org, CREATE_PROBE, kind)).await?;

    let mut decisions = content_audits(&[], &config);
    decisions.extend(unencrypted_audit(
        &config,
        confirmed,
        journal::allows_unencrypted(&config),
    ));
    let (ctx2, g2, config2) = (ctx.clone(), g.clone(), config.clone());
    let created = run_blocking(move || {
        store::create_bridge(
            &ctx2.state.db,
            g2.instance.as_str(),
            &g2.org_id,
            &config2,
            actor(&g2, &ctx2),
            &decisions,
        )
        .map_err(map_store_error)
    })
    .await?;
    let (ctx2, g2, created2, routes) = (
        ctx.clone(),
        g.clone(),
        (created.bridge_id.clone(), created.key_uid.clone()),
        config.routes.clone(),
    );
    let reconciled = run_blocking(move || {
        match reconcile_key_rights(&ctx2, &g2, &created2.1, &routes) {
            Ok(()) => Ok(Ok(())),
            Err(e) => {
                // A bridge that cannot hold the rights its routes need is not
                // left behind half made.
                if let Err(delete_error) = store::delete_bridge(
                    &ctx2.state.db,
                    g2.instance.as_str(),
                    &g2.org_id,
                    &created2.0,
                    actor(&g2, &ctx2),
                ) {
                    tracing::error!(
                        bridge = %created2.0,
                        error = ?delete_error,
                        "a bridge whose key rights could not be written was not rolled back"
                    );
                }
                crate::services::bus_authorizer::bump_acl_generation();
                Ok(Err(e))
            }
        }
    })
    .await?;
    reconciled?;
    Ok(BusPayload::BridgeCreateResponse {
        bridge: detail_response(ctx, &g, created.bridge_id).await?,
    })
}

/// The `(host, port)` pairs a connection names, lowercased, for comparing; an
/// endpoint that does not parse compares by its raw `hosts` and `port`.
fn endpoint_targets(config: &BridgeConfig) -> Vec<String> {
    match supervisor::parse_hosts(&config.endpoint) {
        Ok(hosts) => {
            let mut v: Vec<String> = hosts
                .into_iter()
                .map(|(h, p)| format!("{}:{p}", h.to_lowercase()))
                .collect();
            v.sort();
            v
        }
        Err(_) => vec![format!(
            "raw:{}:{}",
            config.endpoint.get("hosts").unwrap_or(&Value::Null),
            config.endpoint.get("port").unwrap_or(&Value::Null)
        )],
    }
}

/// Stores `config` over the bridge, then brings the rights of its key to what
/// the committed routes need. A connection that now names other hosts first
/// loses its stored secrets (audited as `bus.bridge.secret_clear` with reason
/// `hosts_changed`): a secret must never follow an endpoint somebody redirected.
/// The decisions the change carries (what journal routes store, an unencrypted
/// connection `unencrypted_confirmed`) are audited in its transaction.
/// Answers the stored row and whether secrets were cleared.
async fn apply_config(
    ctx: &HandlerContext,
    g: &Gate,
    row: &DbBusBridge,
    config: BridgeConfig,
    expected_updated_at_ms: i64,
    unencrypted_confirmed: bool,
) -> Result<(DbBusBridge, bool), ProtocolError> {
    let old_config = config_of_row(row)?;
    let mut decisions = content_audits(&old_config.routes, &config);
    decisions.extend(unencrypted_audit(
        &config,
        unencrypted_confirmed,
        journal::allows_unencrypted(&config) && !journal::allows_unencrypted(&old_config),
    ));
    require_new_rights(ctx, g, &old_config.routes, &config.routes).await?;
    require_content_rules(ctx, g, Some(&row.key_uid), &old_config.routes, &config).await?;
    let hosts_changed = endpoint_targets(&old_config) != endpoint_targets(&config);
    let (ctx2, g2, config2, bridge_id) = (
        ctx.clone(),
        g.clone(),
        config.clone(),
        row.bridge_id.clone(),
    );
    let stored_updated_at = row.updated_at_ms;
    let (updated, cleared) = run_blocking(move || {
        let mut cleared = false;
        if hosts_changed {
            // Not for a request that is going to be refused as stale anyway.
            if stored_updated_at != expected_updated_at_ms {
                return Err(refusal(ProtocolErrorCode::Conflict, "bus.bridge_changed"));
            }
            let held =
                store::secret_meta(&ctx2.state.db, g2.instance.as_str(), &g2.org_id, &bridge_id)
                    .map_err(map_store_error)?;
            for secret in held {
                store::secret_clear_because(
                    &ctx2.state.db,
                    g2.instance.as_str(),
                    &g2.org_id,
                    &bridge_id,
                    &secret.name,
                    actor(&g2, &ctx2),
                    Some("hosts_changed"),
                )
                .map_err(map_store_error)?;
                cleared = true;
            }
        }
        let updated = store::update_bridge(
            &ctx2.state.db,
            g2.instance.as_str(),
            &g2.org_id,
            &bridge_id,
            &config2,
            expected_updated_at_ms,
            actor(&g2, &ctx2),
            &decisions,
        )
        .map_err(map_store_error)?;
        Ok((updated, cleared))
    })
    .await?;
    if cleared {
        super::push_shared_secrets(ctx);
    }
    reconcile_after_commit(ctx, g, &updated).await?;
    Ok((updated, cleared))
}

pub(super) async fn bridge_update_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    wire: BusBridgeConfigWire,
    expected_updated_at_ms: i64,
    confirm_unencrypted: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
    let row = run_blocking(move || load_row(&ctx2, &g2, &id)).await?;
    // Only create makes up route ids. A save without them would read as "every
    // route is new and every old one is gone", and the sources would drop what
    // they keep for all of them (an MQTT session each).
    if let Some(index) = wire.routes.iter().position(|r| r.route_id.is_empty()) {
        return Err(invalid(format!(
            "routes[{index}].route_id: the route id is required when a bridge is updated \
             (route_id_required); add a route with bridge_route_set"
        )));
    }
    let config = config_from_wire(&wire, &row.environment)?;
    let stored = config_of_row(&row)?;
    check_journal_table(&config, Some(&stored))?;
    let confirmed = check_unencrypted_confirmed(&config, Some(&stored), confirm_unencrypted)?;
    let (_, secrets_cleared) =
        apply_config(ctx, &g, &row, config, expected_updated_at_ms, confirmed).await?;
    Ok(BusPayload::BridgeUpdateResponse {
        bridge: detail_response(ctx, &g, bridge_id).await?,
        secrets_cleared,
    })
}

pub(super) async fn bridge_route_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    route: BusBridgeRouteWire,
    expected_updated_at_ms: i64,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
    let row = run_blocking(move || load_row(&ctx2, &g2, &id)).await?;
    let mut config = config_of_row(&row)?;
    let route = route_from_wire(&route)?;
    let route_id = route.route_id.clone();
    match config.routes.iter_mut().find(|r| r.route_id == route_id) {
        Some(held) => *held = route,
        None => config.routes.push(route),
    }
    check_config(&config)?;
    apply_config(ctx, &g, &row, config, expected_updated_at_ms, false).await?;
    Ok(BusPayload::BridgeRouteSetResponse {
        bridge: detail_response(ctx, &g, bridge_id).await?,
        route_id,
    })
}

pub(super) async fn bridge_route_remove_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    route_id: String,
    expected_updated_at_ms: i64,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
    let row = run_blocking(move || load_row(&ctx2, &g2, &id)).await?;
    let mut config = config_of_row(&row)?;
    let before = config.routes.len();
    config.routes.retain(|r| r.route_id != route_id);
    if config.routes.len() == before {
        return Err(ProtocolError::not_found("bus.bridge_route_not_found"));
    }
    let consumers = route_consumer_groups(&g.svc, &row.key_uid, Some(&route_id)).await?;
    apply_config(ctx, &g, &row, config, expected_updated_at_ms, false).await?;
    Ok(BusPayload::BridgeRouteRemoveResponse {
        bridge: detail_response(ctx, &g, bridge_id).await?,
        consumers_removed: consumers,
    })
}

/// How many consumer groups the out pumps of a bridge's key (of one route
/// when `route_id` is given) hold on this node: the groups that go with the
/// route (or the bridge). The supervisor of this node deletes them within a
/// tick or two, as soon as its pumps have ended; a replica deletes its copy
/// through the orphan sweep after the grace period. The handler does not
/// delete them itself: a pump that still runs would commit into them again.
async fn route_consumer_groups(
    svc: &Arc<BusService>,
    key_uid: &str,
    route_id: Option<&str>,
) -> Result<u32, ProtocolError> {
    let prefix = match route_id {
        Some(route) => crate::bus::bridge::pump::out_group(key_uid, route),
        None => format!("k:{key_uid}.br-"),
    };
    let svc = svc.clone();
    run_blocking(move || {
        svc.group_ids_with_prefix(&prefix)
            .map(|groups| {
                let distinct: BTreeSet<_> = groups.into_iter().collect();
                u32::try_from(distinct.len()).unwrap_or(u32::MAX)
            })
            .map_err(|e| db_err("bridge consumer groups", anyhow::anyhow!("{e}")))
    })
    .await
}

pub(super) async fn bridge_delete_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    confirm_name: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
    let row = run_blocking(move || load_row(&ctx2, &g2, &id)).await?;
    if row.name != confirm_name {
        return Err(refusal(
            ProtocolErrorCode::BadRequest,
            "bus.bridge_confirm_name_mismatch",
        ));
    }
    let consumers = route_consumer_groups(&g.svc, &row.key_uid, None).await?;
    // The supervisor of each node deletes the cursor topic once its pumps
    // have ended (a pump that still runs would write to it again), like the
    // consumer groups above.
    let (svc, org, id) = (g.svc.clone(), g.org_id.clone(), bridge_id.clone());
    let cursor_removed = run_blocking(move || {
        svc.has_bridge_cursor(&org, &id)
            .map_err(|e| db_err("bridge cursor topic", anyhow::anyhow!("{e}")))
    })
    .await?;
    let (ctx2, g2) = (ctx.clone(), g.clone());
    let removal = run_blocking(move || {
        store::delete_bridge(
            &ctx2.state.db,
            g2.instance.as_str(),
            &g2.org_id,
            &bridge_id,
            actor(&g2, &ctx2),
        )
        .map_err(map_store_error)
    })
    .await?;
    Ok(BusPayload::BridgeDeleteResponse {
        removal: BusBridgeRemovalWire {
            key_uid: removal.key_uid,
            rights_removed: u32::try_from(removal.rights_removed).unwrap_or(u32::MAX),
            policies_removed: u32::try_from(removal.policies_removed).unwrap_or(u32::MAX),
            key_kept: removal.key_kept,
            consumers_removed: consumers,
            cursor_removed,
        },
    })
}

/// Switches the key of a bridge on or off. Off: the supervisor of every node
/// stops the bridge within a tick and reports `key_disabled`; on: it comes
/// back by itself. Rights, secrets and routes stay as they are.
pub(super) async fn bridge_key_set_active_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    active: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
    run_blocking(move || {
        load_row(&ctx2, &g2, &id)?;
        store::set_key_active(
            &ctx2.state.db,
            g2.instance.as_str(),
            &g2.org_id,
            &id,
            active,
            actor(&g2, &ctx2),
        )
        .map(|_| ())
        .map_err(map_store_error)
    })
    .await?;
    Ok(BusPayload::BridgeKeySetActiveResponse {
        bridge: detail_response(ctx, &g, bridge_id).await?,
    })
}

pub(super) async fn bridge_set_enabled_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    enabled: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    if enabled {
        // A journal is enabled only where every node knows its kind (a row
        // the ledger replicates to an older node would be refused there).
        let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
        let row = run_blocking(move || load_row(&ctx2, &g2, &id)).await?;
        if BridgeKind::parse(&row.kind) == Some(BridgeKind::MessageLog) {
            let (svc, db, org) = (g.svc.clone(), ctx.state.db.clone(), g.org_id.clone());
            run_blocking(move || {
                require_nodes_ready(&svc, &db, &org, CREATE_PROBE, BridgeKind::MessageLog)
            })
            .await?;
        }
    }
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.clone());
    run_blocking(move || {
        store::set_enabled(
            &ctx2.state.db,
            g2.instance.as_str(),
            &g2.org_id,
            &id,
            enabled,
            actor(&g2, &ctx2),
        )
        .map(|_| ())
        .map_err(map_store_error)
    })
    .await?;
    Ok(BusPayload::BridgeSetEnabledResponse {
        bridge: detail_response(ctx, &g, bridge_id).await?,
    })
}

/// A secret value is refused above `MAX_SECRET_BYTES` with a stable code, so a
/// request cannot park megabytes in the ledger and in every peer's secrets sync.
fn check_secret_size(value: &str) -> Result<(), ProtocolError> {
    if value.len() > MAX_SECRET_BYTES {
        return Err(refusal(
            ProtocolErrorCode::BadRequest,
            "bus.bridge_secret_too_large",
        ));
    }
    Ok(())
}

pub(super) async fn bridge_secret_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    name: String,
    value: tentaflow_protocol::BusBridgeSecretValue,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    check_secret_size(value.expose())?;
    let (ctx2, g2) = (ctx.clone(), g.clone());
    let secrets = run_blocking(move || {
        store::secret_set(
            &ctx2.state.db,
            &ctx2.state.settings_cipher,
            g2.instance.as_str(),
            &g2.org_id,
            &bridge_id,
            &name,
            BridgeSecret::new(value.expose().to_string()),
            actor(&g2, &ctx2),
        )
        .map_err(map_store_error)?;
        secrets_wire(&ctx2, &g2, &bridge_id)
    })
    .await?;
    super::push_shared_secrets(ctx);
    Ok(BusPayload::BridgeSecretSetResponse { secrets })
}

pub(super) async fn bridge_secret_clear_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    name: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2) = (ctx.clone(), g.clone());
    let secrets = run_blocking(move || {
        store::secret_clear(
            &ctx2.state.db,
            g2.instance.as_str(),
            &g2.org_id,
            &bridge_id,
            &name,
            actor(&g2, &ctx2),
        )
        .map_err(map_store_error)?;
        secrets_wire(&ctx2, &g2, &bridge_id)
    })
    .await?;
    super::push_shared_secrets(ctx);
    Ok(BusPayload::BridgeSecretClearResponse { secrets })
}

// -----------------------------------------------------------------------------
// Status, history, journal
// -----------------------------------------------------------------------------

/// This node's samples of the bridge as chart points: per route the highest lag
/// of the bucket, summed over the routes, with the counts of the bucket.
fn history_of(
    ctx: &HandlerContext,
    g: &Gate,
    config: &BridgeConfig,
    bridge_id: &str,
) -> Vec<BusBridgeHistoryPointWire> {
    let mut buckets: BTreeMap<i64, BusBridgeHistoryPointWire> = BTreeMap::new();
    for route in &config.routes {
        let Ok(samples) = status::read_samples(g.svc.local_db(), bridge_id, &route.route_id) else {
            continue;
        };
        let mut lags: BTreeMap<i64, u64> = BTreeMap::new();
        for sample in samples {
            let ts = sample.sampled_at_ms - sample.sampled_at_ms.rem_euclid(HISTORY_BUCKET_MS);
            let point = buckets.entry(ts).or_insert(BusBridgeHistoryPointWire {
                ts_ms: ts,
                lag: 0,
                out_msgs: 0,
                in_msgs: 0,
                errors: 0,
            });
            point.out_msgs = point.out_msgs.saturating_add(sample.out_msgs);
            point.in_msgs = point.in_msgs.saturating_add(sample.in_msgs);
            point.errors = point.errors.saturating_add(sample.errors);
            let lag = lags.entry(ts).or_default();
            *lag = (*lag).max(sample.lag);
        }
        for (ts, lag) in lags {
            if let Some(point) = buckets.get_mut(&ts) {
                point.lag = point.lag.saturating_add(lag);
            }
        }
    }
    let _ = ctx;
    buckets.into_values().collect()
}

/// The newest `bus.bridge.*` audit rows of one bridge. Blocking.
fn journal_of(
    ctx: &HandlerContext,
    g: &Gate,
    bridge_id: &str,
) -> Result<Vec<BusBridgeJournalEntryWire>, ProtocolError> {
    let rows: Vec<(String, Option<String>, String, Option<String>)> = {
        let conn = ctx
            .state
            .db
            .read()
            .map_err(|e| db_err("audit read", anyhow::anyhow!("{e}")))?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT timestamp, user_id, action, details FROM audit_log \
                 WHERE resource = ?1 AND action LIKE 'bus.bridge.%' \
                   AND id > (SELECT COALESCE(MAX(id), 0) FROM audit_log) - ?3 \
                 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(|e| db_err("audit prepare", e.into()))?;
        let rows = stmt
            .query_map(
                rusqlite::params![
                    format!("bridge:{bridge_id}"),
                    JOURNAL_ENTRIES as i64,
                    JOURNAL_SCAN_ROWS
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(|e| db_err("audit query", e.into()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("audit rows", e.into()))?;
        rows
    };
    let actors: Vec<String> = rows.iter().filter_map(|r| r.1.clone()).collect();
    let labels = SubjectLabels::resolve(&ctx.state.db, &g.org_id, &[], &actors)?;
    Ok(rows
        .into_iter()
        .map(|(ts, user, action, details)| {
            let details = details.unwrap_or_default();
            BusBridgeJournalEntryWire {
                ts_ms: parse_audit_time(&ts),
                code: action
                    .strip_prefix("bus.bridge.")
                    .unwrap_or(&action)
                    .to_string(),
                facts: journal_facts(&details),
                ts,
                action,
                actor_label: user.as_deref().and_then(|u| labels.actor(u)),
                details,
            }
        })
        .collect())
}

/// Unix milliseconds of the audit log's `YYYY-MM-DD HH:MM:SS` (UTC); 0 when
/// the text is not in that shape.
fn parse_audit_time(ts: &str) -> i64 {
    chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S")
        .map(|t| t.and_utc().timestamp_millis())
        .unwrap_or(0)
}

/// The keys of an audit row's details that a client may show, and no others:
/// no route id, no key uid, no generation, no mapping.
const JOURNAL_FACT_KEYS: &[&str] = &[
    "name",
    "enabled",
    "topic",
    "previous_topic",
    "direction",
    "hosts_changed",
    "options_changed",
    "tls_changed",
    "auth_changed",
    "limits_changed",
    "environment_changed",
    "secret",
    "reason",
    "from",
    "to",
    "count",
    "attempted",
    "rights_removed",
    "policies_removed",
    "key_kept",
    "ok",
    "code",
    "last",
    "old",
    "new",
];

/// A fact value is one short token: clipped, control characters dropped.
fn fact_value(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// The facts of an audit row's details: a JSON object (the newer rows) or
/// `key=value` words (the older ones). A list value becomes its length, so
/// `rights_removed` reads as a count.
pub(super) fn journal_facts(details: &str) -> Vec<BusBridgeFactWire> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(details) {
        for (key, value) in map {
            let text = match value {
                Value::String(s) => s,
                Value::Bool(b) => if b { "yes" } else { "no" }.to_string(),
                Value::Number(n) => n.to_string(),
                Value::Array(items) => items.len().to_string(),
                _ => continue,
            };
            pairs.push((key, text));
        }
    } else {
        for word in details.split_whitespace() {
            if let Some((key, value)) = word.split_once('=') {
                pairs.push((key.to_string(), value.to_string()));
            }
        }
    }
    pairs
        .into_iter()
        .filter(|(key, _)| JOURNAL_FACT_KEYS.contains(&key.as_str()))
        .map(|(key, value)| BusBridgeFactWire {
            key,
            value: fact_value(&value),
        })
        .collect()
}

pub(super) async fn bridge_status_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: String,
    include_history: bool,
    include_journal: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let (ctx2, g2) = (ctx.clone(), g.clone());
    let mut response = run_blocking(move || {
        let row = load_row(&ctx2, &g2, &bridge_id)?;
        let read = read_status(
            &ctx2.state.db,
            &g2.svc,
            &g2.org_id,
            expected_reporters(&ctx2, &g2),
        );
        let now = bus::now_ms();
        let own = || read.snapshots.iter().filter(|s| s.bridge_id == bridge_id);
        let reset_names = reset_labels(&ctx2, &g2, own())?;
        let mut status: Vec<BusBridgeNodeStatusWire> = own()
            .map(|s| node_status_wire(&ctx2, s, now, &reset_names))
            .collect();
        status.sort_by(|a, b| (!a.is_local, &a.node_id).cmp(&(!b.is_local, &b.node_id)));
        let history = if include_history {
            history_of(&ctx2, &g2, &config_of_row(&row)?, &bridge_id)
        } else {
            Vec::new()
        };
        let journal = if include_journal {
            journal_of(&ctx2, &g2, &bridge_id)?
        } else {
            Vec::new()
        };
        Ok(BusPayload::BridgeStatusResponse {
            bridge_id,
            status,
            status_complete: read.complete,
            history,
            journal,
        })
    })
    .await?;
    if let BusPayload::BridgeStatusResponse {
        bridge_id, status, ..
    } = &mut response
    {
        saved_positions(ctx, &g, bridge_id, status).await;
    }
    Ok(response)
}

// -----------------------------------------------------------------------------
// Test connection
// -----------------------------------------------------------------------------

pub(super) async fn bridge_test_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    bridge_id: Option<String>,
    draft: Option<BusBridgeConfigWire>,
    inline: Vec<BusBridgeSecretInputWire>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_bridge(ctx, instance_id)?;
    let mut secrets: BTreeMap<String, BridgeSecret> = BTreeMap::new();
    let (config, id) = match (bridge_id, draft) {
        (Some(id), None) => {
            let (ctx2, g2, id2) = (ctx.clone(), g.clone(), id.clone());
            let (row, stored) = run_blocking(move || {
                let row = load_row(&ctx2, &g2, &id2)?;
                let mut stored = BTreeMap::new();
                for name in SECRET_NAMES {
                    if let Some(secret) = store::secret_get(
                        &ctx2.state.db,
                        &ctx2.state.settings_cipher,
                        g2.instance.as_str(),
                        &g2.org_id,
                        &id2,
                        name,
                    )
                    .map_err(map_store_error)?
                    {
                        stored.insert((*name).to_string(), secret);
                    }
                }
                Ok((row, stored))
            })
            .await?;
            secrets = stored;
            (config_of_row(&row)?, id)
        }
        (None, Some(wire)) => {
            let db = ctx.state.db.clone();
            let default_environment = run_blocking(move || {
                Ok(crate::services::environment::get_node_environment(&db)
                    .as_str()
                    .to_string())
            })
            .await?;
            (
                build_config(&wire, &default_environment)?,
                "draft".to_string(),
            )
        }
        _ => {
            return Err(invalid(
                "name a stored bridge or a draft, not both and not neither",
            ))
        }
    };
    for input in inline {
        model::validate_secret_name(&input.name).map_err(|e| invalid(e.0))?;
        if input.value.expose().is_empty() {
            return Err(invalid("a secret cannot be empty"));
        }
        check_secret_size(input.value.expose())?;
        secrets.insert(
            input.name,
            BridgeSecret::new(input.value.expose().to_string()),
        );
    }

    let steps = test_connection::run(
        supervisor::driver_factory(),
        g.svc.node_environment(),
        &id,
        &config,
        secrets,
    )
    .await;
    let ok = steps.iter().all(|s| s.ok);
    let failed_at = steps
        .iter()
        .find(|s| !s.ok)
        .map_or("none", |s| s.message_code);
    let details = format!(
        "name={} kind={} hosts={} ok={ok} first_failure={failed_at}",
        config.name,
        config.kind.as_str(),
        hosts_for_audit(&config),
    );
    let (ctx2, user, resource) = (ctx.clone(), g.user_id.clone(), format!("bridge:{id}"));
    let (node_id, node_label) = run_blocking(move || {
        let _ = repository::log_audit(
            &ctx2.state.db,
            Some(&user),
            None,
            "bus.bridge.test",
            Some(&resource),
            Some(&details),
            None,
            Some(&ctx2.state.local_node_id),
        );
        let local = ctx2.state.local_node_id.to_string();
        let label = super::super::app_route::node_display_name_in(&ctx2.state, &local);
        Ok((local, label))
    })
    .await?;
    Ok(BusPayload::BridgeTestResponse {
        ok,
        node_label,
        node_id,
        steps: steps
            .into_iter()
            .map(|s| BusBridgeTestStepWire {
                step: s.step.to_string(),
                ok: s.ok,
                ms: s.ms,
                message_code: s.message_code.to_string(),
                hint_code: s.hint_code.to_string(),
                detail: s.detail,
            })
            .collect(),
    })
}

/// `host:port,...` of a connection for an audit row; empty when it does not
/// parse. A host text with an `@` (a pasted `user:pass@host`) is left out.
fn hosts_for_audit(config: &BridgeConfig) -> String {
    supervisor::parse_hosts(&config.endpoint)
        .map(|hosts| {
            hosts
                .into_iter()
                .filter(|(host, _)| !host.contains('@'))
                .map(|(host, port)| format!("{host}:{port}"))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default()
}
