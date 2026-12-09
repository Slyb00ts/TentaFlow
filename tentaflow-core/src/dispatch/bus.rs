// =============================================================================
// Plik: dispatch/bus.rs - TentaBus M1 dispatch handlers (SUM/tentabus/PLAN.md §6.2)
// =============================================================================
//
// plan-app-platform §4.2/§7 W7: ONE dispatch function, `bus_dispatch`, at
// session tier `UserSession`. PLAN §6.2's original two-tier split
// (`#[policy(UserSession)]`/`#[policy(Admin)]` - a global site-admin
// session for `OffsetReset`/`AclSet`/`QuotaSet`/etc. via a separate
// `bus_dispatch_admin` fn) is RETIRED: every request now names its
// instance on the wire (`BusEnvelope`, §3.1), and authority is the
// addressed instance's addon permission matrix (`bus.read`/`bus.write`/
// `bus.admin`) - for admin variants, the DOUBLE LOCK of `gate_admin`
// (matrix `bus.admin` AND the caller's org Admin role, see `gate_admin`'s
// own doc). Every request/response variant is registered via
// `inventory::submit!` (wzór `dispatch/benchmark.rs:248-298`), all pointing
// at `bus_dispatch`'s own macro-generated dispatch wrapper.
//
// BLOCKING: `BusService::publish`/`open_consumer`/`ConsumerHandle::fetch`
// are synchronous and may block on disk I/O or a bounded sleep (see
// `bus/mod.rs`'s own module-level BLOCKING warning). Every call into them
// from this file goes through `run_blocking`, which wraps
// `tokio::task::spawn_blocking` - never called directly from an async body.
//
// MessagesBrowse/DlqList (follow-up toru P task 1): both now call
// `BusService::peek` - a stateless, one-shot, no-`bus_groups`-row read added
// specifically for this UI surface - instead of opening a throwaway
// consumer under a random group name the way M1's first cut did. `peek`
// audits `bus.messages.browse` itself (once per partition it reads that
// actually returns >= 1 record - P3-5 follow-up, `KRYTYK-M1-R3.md`: an
// empty read of a partition is not a data access), so this file no longer
// writes that row a second time. See `peek_topic`'s doc for how a
// multi-partition browse's `limit`/`from_offset(s)` map onto per-partition
// `peek` calls.
//
// `TopicDetail`'s per-partition figures (`log_end_offset`/`earliest_offset`/
// `size_bytes`/`segments`) similarly come from `BusService::partition_stats`
// (also follow-up toru P task 1/3) - another no-consumer-session read.
//
// M1-R2 review N-1/N-7, coordinator decisions 1/3: this file used to keep a
// fixed, reused `tf-system-probe` ("PROBE_GROUP") consumer group alive
// purely to read a partition's high watermark via `lag()` on a group that
// never actually consumes anything - `GroupDetail`'s per-partition high
// watermark and `OffsetReset::Latest` both used it. Both now read
// `BusService::partition_stats` instead (a no-consumer-session,
// no-`bus_groups`-row read), so nothing in this file opens that probe
// consumer anymore. `OffsetReset::Earliest` also used to go through a REAL
// consumer's `seek_to_earliest` (which internally commits via the same
// monotonicity-guarded path a normal consumer's `commit` uses) - it now
// goes through the same `svc.reset_offset` admin path
// (`force_commit`/`bus.offset.reset` audit) every other reset mode already
// used, since `Earliest` moving a commit BACKWARD is exactly `reset_offset`'s
// job, not a real consumer's. `GROUP_ID_HIDDEN_PREFIX` below is defense in
// depth against a leftover `tf-*`-named row (the old probe's, or a future
// one) ever surfacing in `GroupList`/KPI counts/lag totals - `bus::init`
// also deletes any leftover legacy `tf-system-probe` row outright.
//
// ACL/RBAC split: see `services::bus_authorizer`'s module doc for exactly
// what the per-topic ACL layer does and does NOT model (no produce/consume/
// admin action column on `resource_permissions`).

use bytes::Bytes;
use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    BusAclEntryWire, BusBrowsePartitionInfoWire, BusCapabilitiesWire, BusDlqListResultWire,
    BusDlqRecordWire, BusDlqSampleWire, BusFailoverEventWire, BusFieldActionWire,
    BusFieldHashKeyWire, BusFieldPolicyWire, BusGroupDetailWire, BusGroupLagSeriesWire,
    BusGroupLagSummaryWire, BusGroupPartitionDetailWire, BusGroupStatsWire, BusGroupSummaryWire,
    BusHeaderWire, BusLagSampleWire, BusLeaderBlockerWire, BusLeaderLoadWire,
    BusLeaderMoveResultWire, BusLeaderMoveWire, BusMessagePreviewWire, BusMessagesBrowseResultWire,
    BusOffsetResetMode, BusPartitionInfoWire, BusPartitionOffsetWire, BusPartitionReplicaWire,
    BusPayload, BusQuotaWire, BusReplicaLagWire, BusReplicaNodeWire, BusSchemaSubjectWire,
    BusSchemaVersionWire, BusStatsSnapshotWire, BusSubjectWire, BusTopicAccessWire,
    BusTopicConfigWire, BusTopicDlqSeriesWire, BusTopicOptionsWire, BusTopicStatsWire,
    BusTopicSummaryWire, MessageBody, ProtocolError, ProtocolErrorCode,
};

use super::HandlerContext;
use crate::auth::actor::ActorKind;
use crate::bus::leader_balance::{
    LeaderBalanceError, MoveStatus, RequestedMove, RunContext, TopicMoveFailure,
};
use crate::bus::{
    self, dlq, field_policies, instance::BusInstanceId, quota, schema_registry, topics,
    BusCallContext, BusServiceError, NodeForwarding, PartitionReplicaInfo, ReplError,
    ReplicaLagInfo, ReplicaNodeInfo, UnavailableReason,
};
use crate::db::repository;
use crate::dispatch::app_gate;
use crate::dispatch::SessionAuthKind;
use crate::services::rbac::OrgContext;

const PERM_READ: &str = "bus.read";
const PERM_WRITE: &str = "bus.write";
const PERM_ADMIN: &str = "bus.admin";
/// Creating and changing bridges to external systems: data leaves the bus, so
/// it is its own critical permission, default deny.
pub(crate) const PERM_BRIDGE: &str = "bus.bridge";

/// Any group whose id starts with this prefix is internal/ephemeral
/// tooling, never a real consumer - hidden from `GroupList`, group KPI
/// counts (`StatsSnapshot.group_count`/`paused_group_count`), and lag
/// totals (M1-R2 review N-7, coordinator decision 3). Currently the only
/// group ever created under it was the now-retired `tf-system-probe`
/// (`bus::LEGACY_PROBE_GROUP_ID`, deleted outright at `bus::init`) - this
/// filter stays even though nothing in this file creates a `tf-`-prefixed
/// group anymore, as defense in depth against a leftover row (or a future
/// internal tool reusing the convention) ever leaking into the UI.
const GROUP_ID_HIDDEN_PREFIX: &str = "tf-";

fn is_hidden_group(group_id: &str) -> bool {
    group_id.starts_with(GROUP_ID_HIDDEN_PREFIX)
}

/// Per-record payload preview budget (PLAN §6.2's "podgląd... zredagowany" -
/// this is the per-row cut, independent of the 1 MiB TOTAL response budget
/// `fetch`'s own `max_bytes` argument enforces at the source).
const PREVIEW_MAX_BYTES: usize = 4096;

/// Server-side ceiling for `MessagesBrowseRequest`/`DlqListRequest.limit`
/// (PLAN §6.2: "≤ 100 rekordów").
const BROWSE_MAX_RECORDS: u32 = 100;

/// Server-side ceiling for `DlqRetryAllRequest.max_records` (PLAN §6.2:
/// "Ponów wszystkie" - bounded batch, never "retry the entire DLQ" in one
/// call).
const DLQ_RETRY_ALL_MAX: u32 = 500;
/// Waiting DLQ records one "Ponów wszystkie" reads at most, in total over
/// all partitions: records rejected at write stay listed and are read again
/// on every call, so without a cap a DLQ full of them would be scanned whole
/// each time. The ones it read are reported (`skipped_rejected`) so the
/// operator learns to discard them.
const DLQ_RETRY_ALL_SCAN_MAX: usize = 5_000;

fn require_org(ctx: &HandlerContext) -> Result<&OrgContext, ProtocolError> {
    ctx.org_context
        .as_ref()
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

/// plan-app-platform §4.2: one gated call's resolved context - the
/// instance, its running engine, and the caller. Replaces the W4 stopgap
/// (`resolve_instance_addon_id`/`resolve_instance_id` via `app_gate::
/// sole_enabled_instance`, finding 2): the instance now comes from the
/// `BusEnvelope` the caller addressed on the wire, never a guess, so two
/// open instance screens can never cross-talk through an ambiguous
/// default.
#[derive(Clone)]
struct Gate {
    instance: BusInstanceId,
    svc: std::sync::Arc<bus::BusService>,
    org_id: String,
    user_id: String,
}

/// `BusInstanceId::parse` (shape only, before any DB read - the trust
/// boundary for an externally supplied id) → the addon permission matrix of
/// THAT instance (`app_gate::require_instance_permission`: existence,
/// enabled, and the caller's grant - `AppUnavailable`/`PolicyDenied`) → the
/// running engine (`bus::instance`, `None` only when the DB says enabled
/// but nothing actually started it on this node yet - a narrower race than
/// the app gate's own check, same `AppUnavailable` code either way).
fn gate(ctx: &HandlerContext, instance_id: &str, permission: &str) -> Result<Gate, ProtocolError> {
    let id = BusInstanceId::parse(instance_id)
        .map_err(|e| ProtocolError::bad_request(format!("bus.invalid_instance_id: {e}")))?;
    app_gate::require_instance_permission(ctx, BusInstanceId::PACKAGE_ID, instance_id, permission)?;
    let svc = bus::instance(&id).ok_or_else(|| {
        ProtocolError::new(
            ProtocolErrorCode::AppUnavailable,
            "the bus is not running on this node",
        )
    })?;
    let org = require_org(ctx)?;
    Ok(Gate {
        instance: id,
        svc,
        org_id: org.org_id.clone(),
        user_id: org.user_id.clone(),
    })
}

fn gate_read(ctx: &HandlerContext, instance_id: &str) -> Result<Gate, ProtocolError> {
    gate(ctx, instance_id, PERM_READ)
}

fn gate_write(ctx: &HandlerContext, instance_id: &str) -> Result<Gate, ProtocolError> {
    gate(ctx, instance_id, PERM_WRITE)
}

/// DOUBLE LOCK (plan-app-platform §4.2, owner decision): `bus.admin` in the
/// instance matrix AND the caller's org Admin role. The matrix can delegate
/// `bus.admin` to a non-admin operator; the org role cannot be delegated -
/// every destructive/admin action needs both. `bus_dispatch_admin` (the
/// separate site-Admin-tier dispatch fn + `register_bus_admin_variant!`)
/// is retired: every admin variant now runs at `UserSession` tier through
/// this gate instead of a site-admin session tier, which is at least as
/// strong for a delegated operator and strictly more auditable per
/// instance (the matrix grant + org role are BOTH instance/org scoped;
/// `SessionAuthKind::Admin` was neither).
fn gate_admin(ctx: &HandlerContext, instance_id: &str) -> Result<Gate, ProtocolError> {
    let g = gate(ctx, instance_id, PERM_ADMIN)?;
    if !ctx.org_context.as_ref().is_some_and(|o| o.has("org.admin")) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "org Admin role required",
        ));
    }
    Ok(g)
}

#[path = "bus_bridge.rs"]
mod bridge;

/// `bus.bridge` in the instance matrix AND the caller's org Admin role (P5):
/// the owner of a bridge decides where bus data goes, which administering the
/// topics does not include.
fn gate_bridge(ctx: &HandlerContext, instance_id: &str) -> Result<Gate, ProtocolError> {
    let g = gate(ctx, instance_id, PERM_BRIDGE)?;
    if !ctx.org_context.as_ref().is_some_and(|o| o.has("org.admin")) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "org Admin role required",
        ));
    }
    Ok(g)
}

/// Builds a `BusCallContext` from an already-resolved `Gate` - `actor` is
/// the session's `user_id` (same string `PermissionMatrix`/`log_audit` key
/// against), `origin` is always `"ui"` (this dispatch surface is the ONLY
/// caller of `bus::*` that speaks for the dashboard, as opposed to flow/
/// addon/mesh origins PLAN §6.1 also describes but which land through
/// different call sites entirely).
///
/// `correlation_id` is a fresh UUID per operation (TB-02): the per-connection
/// WS frame counter it used to carry restarts at 1 on every connection, so
/// two operations on different sockets shared an id.
fn bus_ctx(g: &Gate) -> BusCallContext {
    BusCallContext {
        instance_id: g.instance.clone(),
        org_id: g.org_id.clone(),
        actor: Some(g.user_id.clone()),
        actor_kind: ActorKind::User,
        correlation_id: Some(crate::bus::correlation::mint()),
        origin: "ui".to_string(),
    }
}

/// Resolves the engine for a `BusCallContext` that already names its
/// instance - used by helpers below the gate (`peek_topic`/
/// `filter_out_discarded`) that only carry a `bctx`, not the whole `Gate`.
/// Same `AppUnavailable` shape `gate` itself uses; this is what `service()`/
/// `bus::global()` (the W4 single-instance shim) used to paper over here -
/// those helpers previously resolved the shim's "the one running engine"
/// instead of `bctx.instance_id`, silently correct only because exactly one
/// instance ever ran on this node.
fn instance_service(id: &BusInstanceId) -> Result<std::sync::Arc<bus::BusService>, ProtocolError> {
    bus::instance(id).ok_or_else(|| {
        ProtocolError::new(
            ProtocolErrorCode::AppUnavailable,
            "the bus is not running on this node",
        )
    })
}

/// Runs a blocking `bus::*` call off the async runtime's worker thread (see
/// this file's module-level BLOCKING doc). The closure returns a
/// `ProtocolError` directly so every call site maps its own domain error
/// (`map_bus_error`/`db_err`) INSIDE the closure, not after the join.
async fn run_blocking<T, F>(f: F) -> Result<T, ProtocolError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ProtocolError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ProtocolError::internal(format!("bus.blocking_task_failed: {e}")))?
}

fn db_err(scope: &str, error: anyhow::Error) -> ProtocolError {
    tracing::warn!(scope, error = %error, "tentabus database error");
    ProtocolError::internal(format!("bus.db_error: {scope}"))
}

/// Maps every `BusServiceError` variant to a `ProtocolError` carrying a
/// stable `bus.<snake_case>` code as the FIRST token of `message` (PLAN
/// §6.2: "błędy mapowane... ze stabilnymi kodami stringowymi") - this
/// crate's `ProtocolError` has no separate string-code field, only the
/// coarse `ProtocolErrorCode` enum, so the stable code rides in `message`
/// exactly like every other domain-specific error prefix already used
/// throughout `dispatch/`.
fn map_bus_error(e: BusServiceError) -> ProtocolError {
    match e {
        BusServiceError::NotInitialized => {
            ProtocolError::internal("bus.not_initialized: TentaBus is not running")
        }
        BusServiceError::Db(m) => ProtocolError::internal(format!("bus.db_error: {m}")),
        BusServiceError::Fjall(m) => ProtocolError::internal(format!("bus.fjall_error: {m}")),
        BusServiceError::Codec(m) => ProtocolError::internal(format!("bus.codec_error: {m}")),
        BusServiceError::Io(m) => ProtocolError::internal(format!("bus.io_error: {m}")),
        BusServiceError::Engine(err) => {
            ProtocolError::internal(format!("bus.engine_error: {err}"))
        }
        BusServiceError::InvalidTopicName { name, reason } => ProtocolError::bad_request(
            format!("bus.invalid_topic_name: '{name}' {reason}"),
        ),
        BusServiceError::InvalidTopicConfig { reason } => {
            ProtocolError::bad_request(format!("bus.invalid_topic_config: {reason}"))
        }
        BusServiceError::CorruptTopicRow { name, field, value } => ProtocolError::internal(
            format!("bus.corrupt_topic_row: {name}.{field}='{value}'"),
        ),
        BusServiceError::TopicAlreadyExists { name } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.topic_already_exists: '{name}'"),
        ),
        BusServiceError::TopicNotFound { name } => {
            ProtocolError::not_found(format!("bus.topic_not_found: '{name}'"))
        }
        BusServiceError::PermissionDenied { action, topic } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.permission_denied: {action} on '{topic}'"),
        ),
        BusServiceError::QuotaExceeded { retry_after_ms } => ProtocolError::new(
            ProtocolErrorCode::RateLimited,
            format!("bus.quota_exceeded: retry after {retry_after_ms} ms"),
        ),
        BusServiceError::QuotaRequestTooLarge {
            unit,
            amount,
            capacity,
        } => ProtocolError::bad_request(format!(
            "bus.quota_request_too_large: {amount} {unit} exceeds capacity {capacity} {unit}/s"
        )),
        BusServiceError::MaxTopicsExceeded {
            org_id: _,
            max,
            current,
        } => ProtocolError::bad_request(format!(
            "bus.max_topics_exceeded: {current}/{max}"
        )),
        BusServiceError::MaxPartitionsExceeded {
            org_id: _,
            max,
            current,
            requested,
        } => ProtocolError::bad_request(format!(
            "bus.max_partitions_exceeded: {current} existing + {requested} requested > {max}"
        )),
        BusServiceError::MaxBytesTotalExceeded {
            org_id: _,
            max,
            current,
            requested,
        } => ProtocolError::bad_request(format!(
            "bus.max_bytes_total_exceeded: {current} stored + {requested} requested > {max}"
        )),
        // PLAN §7.2: `bus.autocreate` is off for this org, so a publish that
        // opted into auto-creation may not have it. `PolicyDenied` rather
        // than `bad_request`: the request itself was well-formed, an
        // org-level setting refused it - same class as `PermissionDenied`.
        BusServiceError::AutocreateDisabled { org_id: _, topic } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!(
                "bus.autocreate_disabled: '{topic}' (org setting '{}' is off)",
                bus::AUTOCREATE_SETTING_KEY
            ),
        ),
        BusServiceError::Throttled { retry_after_ms } => ProtocolError::new(
            ProtocolErrorCode::RateLimited,
            format!("bus.throttled: retry after {retry_after_ms} ms"),
        ),
        BusServiceError::PayloadTooLarge {
            len,
            max_inline_bytes,
        } => ProtocolError::bad_request(format!(
            "bus.payload_too_large: {len} bytes exceeds max_inline_bytes {max_inline_bytes}"
        )),
        BusServiceError::DedupKeyRequired { topic } => ProtocolError::bad_request(format!(
            "bus.dedup_key_required: topic '{topic}'"
        )),
        BusServiceError::ProducerFenced { current_epoch } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.producer_fenced: current epoch {current_epoch}"),
        ),
        BusServiceError::EnvironmentMismatch {
            topic_env,
            node_env,
        } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!(
                "bus.environment_mismatch: topic={} node={}",
                topic_env.as_str(),
                node_env.as_str()
            ),
        ),
        BusServiceError::InvalidArgument(msg) => {
            ProtocolError::bad_request(format!("bus.invalid_argument: {msg}"))
        }
        BusServiceError::NotSubscribed { topic, partition } => ProtocolError::bad_request(
            format!("bus.not_subscribed: '{topic}'/{partition}"),
        ),
        BusServiceError::OffsetRegression {
            topic,
            partition,
            requested,
            committed,
        } => ProtocolError::bad_request(format!(
            "bus.offset_regression: '{topic}'/{partition} requested={requested} < committed={committed}"
        )),
        BusServiceError::OffsetOutOfRange {
            topic,
            partition,
            requested,
            earliest,
            latest,
        } => ProtocolError::bad_request(format!(
            "bus.offset_out_of_range: '{topic}'/{partition} requested={requested} earliest={earliest} latest={latest}"
        )),
        BusServiceError::GroupPaused { group, topic } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.group_paused: '{group}' on '{topic}'"),
        ),
        // Same code and wording `group_detail_v1` answers for a missing row.
        BusServiceError::GroupNotFound { group, topic } => {
            ProtocolError::not_found(format!("bus.group_not_found: '{group}' on '{topic}'"))
        }
        BusServiceError::DlqOfDlqNotAllowed { topic } => {
            ProtocolError::bad_request(format!("bus.dlq_of_dlq_not_allowed: '{topic}'"))
        }
        BusServiceError::TopicUsedByBridge { topic, bridge } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.topic_used_by_bridge: '{topic}' by '{bridge}'"),
        ),
        BusServiceError::DlqRecordHandled {
            topic,
            partition,
            offset,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.dlq_record_handled: '{topic}' {partition}/{offset}"),
        ),
        BusServiceError::DlqRetryRequarantineFailed {
            topic,
            partition,
            offset,
        } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.dlq_retry_requarantine_failed: '{topic}' {partition}/{offset}"),
        ),
        BusServiceError::DlqRetryDeduplicated {
            topic,
            partition,
            offset,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.dlq_retry_deduplicated: '{topic}' {partition}/{offset}"),
        ),
        // Same "retry against another node" shape as `NotLeader`; the
        // leader is named only when known, as `leader_node_id=<id>`.
        BusServiceError::DlqRetrySourceNotLeader {
            topic,
            partition,
            leader_node_id,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            match leader_node_id {
                Some(node) => format!(
                    "bus.dlq_retry_source_not_leader: '{topic}'/{partition} leader_node_id={node}"
                ),
                None => format!("bus.dlq_retry_source_not_leader: '{topic}'/{partition}"),
            },
        ),
        BusServiceError::PartitionPoisoned { topic, partition } => ProtocolError::internal(
            format!("bus.partition_poisoned: '{topic}'/{partition}"),
        ),
        BusServiceError::PartialPublish { acked, source } => ProtocolError::internal(format!(
            "bus.partial_publish: {} partition(s) already applied before failing: {source}",
            acked.len()
        )),
        // WHY: dedicated variant (follow-up toru P, task 6) replacing the
        // earlier `InvalidArgument(MAX_GROUPS_EXCEEDED_PREFIX)` workaround -
        // reuses the SAME stable code string via `bus::MAX_GROUPS_EXCEEDED_
        // PREFIX` so no client-visible error code changes.
        BusServiceError::MaxGroupsExceeded {
            org_id: _,
            max,
            current,
        } => ProtocolError::bad_request(format!(
            "{}: {current}/{max}",
            bus::MAX_GROUPS_EXCEEDED_PREFIX
        )),
        // M2 (PLAN-M2 §1e): `Conflict` for `NotLeader` - same "retry
        // against a different node/target" shape as `TopicAlreadyExists`/
        // `ProducerFenced` above, not a client input error. `NotAvailable`
        // for the other three: the partition/replica set genuinely cannot
        // serve the request right now, not a bad request or a stale write.
        // The leader is named as `leader_node_id=<id>` only when known: the
        // UI reads the first "leader..." token after the code as the node to
        // point at, so an unknown leader must not print another one.
        BusServiceError::NotLeader {
            leader_node_id,
            leader_epoch,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            match leader_node_id {
                Some(node) => {
                    format!("bus.not_leader: leader_node_id={node} leader_epoch={leader_epoch}")
                }
                None => format!("bus.not_leader: epoch={leader_epoch}"),
            },
        ),
        BusServiceError::NotEnoughReplicas { isr, required } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.not_enough_replicas: isr={isr} required={required}"),
        ),
        BusServiceError::AckTimeout { acked, required } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.ack_timeout: acked={acked} required={required}"),
        ),
        // The request reached the partition leader and no answer came back:
        // the records may be in the log, so a client must not blindly retry.
        BusServiceError::ForwardOutcomeUnknown { leader_node_id } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.forward_outcome_unknown: leader_node_id={leader_node_id}"),
        ),
        BusServiceError::PartitionUnavailable { reason } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.partition_unavailable: {reason}"),
        ),
        BusServiceError::RemoteFailure => ProtocolError::internal(
            "bus.remote_error: the partition leader failed while serving the request",
        ),
        // SUM/tentabus/POLITYKI-POL.md: a field policy rejected this
        // request/payload - a client input error, same shape as
        // `InvalidArgument` above.
        BusServiceError::FieldNotAllowed { topic, fields } => ProtocolError::bad_request(format!(
            "bus.field_not_allowed: topic '{topic}' fields={fields:?}"
        )),
        BusServiceError::RequiredFieldMissing { topic, fields } => ProtocolError::bad_request(
            format!("bus.required_field_missing: topic '{topic}' fields={fields:?}"),
        ),
        BusServiceError::FieldPolicyPayloadMalformed { topic, format } => ProtocolError::bad_request(
            format!("bus.field_policy_payload_malformed: topic '{topic}' expected {format}"),
        ),
        BusServiceError::FieldPolicyChanged { topic } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.field_policy_changed: topic '{topic}'"),
        ),
        BusServiceError::KeyNeedsTopicWideRule { topic, direction } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.key_needs_topic_wide_rule: topic '{topic}' direction={direction}"),
        ),
        BusServiceError::FieldHashKeyNotFound { org_id } => {
            ProtocolError::not_found(format!("bus.field_hash_key_not_found: organization '{org_id}'"))
        }
        BusServiceError::FieldHashKeyChanged { org_id } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.field_hash_key_changed: organization '{org_id}'"),
        ),
        // SUM/tentabus/PLAN-F3.md §4.7/§6 - schema registry errors.
        // `SchemaViolation`/`SchemaIncompatible`/`SchemaRefIdCollision` are
        // all caller input problems (a bad payload, an incompatible new
        // version, an astronomically unlikely hash collision the caller can
        // retry past) - `bad_request`, same shape
        // as the field-policy errors above. `SchemaNotFound`/
        // `SchemaVersionNotFound` name a missing resource, like
        // `TopicNotFound` above.
        BusServiceError::SchemaViolation {
            topic,
            subject,
            version,
            detail,
        } => ProtocolError::bad_request(format!(
            "bus.schema_violation: topic '{topic}' subject '{subject}' version {version}: {detail}"
        )),
        BusServiceError::SchemaNotFound { subject } => {
            ProtocolError::not_found(format!("bus.schema_not_found: '{subject}'"))
        }
        BusServiceError::SchemaVersionNotFound { subject, version } => ProtocolError::not_found(
            format!("bus.schema_version_not_found: '{subject}' version {version}"),
        ),
        BusServiceError::SchemaIncompatible {
            subject,
            mode,
            detail,
        } => ProtocolError::bad_request(format!(
            "bus.schema_incompatible: '{subject}' mode={mode}: {detail}"
        )),
        BusServiceError::SchemaCompareTooComplex {
            subject,
            mode,
            detail,
        } => ProtocolError::bad_request(format!(
            "bus.schema_compare_too_complex: '{subject}' mode={mode}: {detail}"
        )),
        BusServiceError::SchemaRefIdCollision { subject, version } => ProtocolError::bad_request(
            format!("bus.schema_ref_id_collision: '{subject}' version {version}"),
        ),
        // plan-app-platform §7 W4 findings 1/4: these two variants are the
        // engine's own last-line defence against a mis-resolved instance -
        // they should never actually surface through a correctly-wired
        // dispatch gate (which already resolved `bctx.instance_id` from the
        // same lookup as `service()`/`require_read`/`require_admin`), but if
        // one ever does, it means an internal wiring bug rather than caller
        // input, so `internal` rather than `bad_request`.
        BusServiceError::InstanceMismatch {
            engine_instance,
            ctx_instance,
        } => ProtocolError::internal(format!(
            "bus.instance_mismatch: request addressed '{ctx_instance}' but resolved engine '{engine_instance}'"
        )),
        BusServiceError::AuthorizerInstanceMismatch {
            engine_instance,
            authorizer_instance,
        } => ProtocolError::internal(format!(
            "bus.authorizer_instance_mismatch: authorizer wired for '{authorizer_instance}' but engine is '{engine_instance}'"
        )),
    }
}

/// Maps `ReplError` (PLAN-M2 §1e) - the narrower error surface
/// `ReplicationCoordinator::{reassign,transfer_leader}` return directly,
/// separate from `BusServiceError`/`map_bus_error` above - to a stable
/// `bus.<snake_case>` code, same convention as `map_bus_error`. Only
/// `Reassign`/`LeaderTransfer` (`bus_dispatch_admin`) call into this: every
/// other M2 write path (`publish`/`open_consumer`/`fetch`/`commit`, agent
/// S's territory) maps its own `ReplError` into `BusServiceError` BEFORE it
/// ever reaches this dispatch layer, so `map_bus_error` alone covers it.
fn map_repl_error(e: ReplError) -> ProtocolError {
    match e {
        ReplError::NoAssignment { topic, partition } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.partition_unavailable: no partition assignment for '{topic}'/{partition}"),
        ),
        ReplError::NotEnoughReplicas {
            topic,
            partition,
            isr,
            required,
        } => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("bus.not_enough_replicas: '{topic}'/{partition} isr={isr} required={required}"),
        ),
        ReplError::NotAReplica {
            topic,
            partition,
            node_id,
        } => ProtocolError::bad_request(format!(
            "bus.not_a_replica: '{node_id}' is not a replica of '{topic}'/{partition}"
        )),
        ReplError::EpochFenced { have, requested } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.not_leader: epoch fenced have={have} requested={requested}"),
        ),
        // The leader is named the way a refused read or write names it, so one
        // reader of the text finds `leader_node_id` and `leader_epoch` in every
        // `bus.not_leader`; none is named when none is known.
        ReplError::NotPartitionLeader {
            leader,
            leader_epoch,
            ..
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            if leader.is_empty() {
                format!("bus.not_leader: epoch={leader_epoch}")
            } else {
                format!("bus.not_leader: leader_node_id={leader} leader_epoch={leader_epoch}")
            },
        ),
        ReplError::TransferTargetBehind {
            topic,
            partition,
            node_id,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.transfer_target_behind: '{node_id}' has not caught up with the leader of \
                 '{topic}'/{partition}"
            ),
        ),
        ReplError::TransferBlocked { topic, reason } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.transfer_blocked: leadership of '{topic}' cannot be moved now ({reason})"),
        ),
        ReplError::TransferOutcomeUnknown { topic, partition } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.transfer_outcome_unknown: the answer to moving '{topic}'/{partition} did \
                 not come; check where it is led before asking again"
            ),
        ),
        ReplError::TransferRefused { reason } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.transfer_refused: the leader refused the transfer ({reason})"),
        ),
        ReplError::NodeWithoutForwarding { node_id } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.node_without_forwarding: '{node_id}' does not take forwarded requests, so \
                 leadership cannot move to it"
            ),
        ),
        ReplError::Internal(msg) => {
            ProtocolError::internal(format!("bus.replication_internal_error: {msg}"))
        }
    }
}

fn parse_opt<T>(
    field: &'static str,
    value: Option<String>,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, ProtocolError> {
    match value {
        None => Ok(None),
        Some(s) => parse(&s).map(Some).ok_or_else(|| {
            ProtocolError::bad_request(format!("bus.invalid_field: {field} = '{s}'"))
        }),
    }
}

/// Wire sentinel for `BusTopicOptionsWire.durability` (see that field's own
/// doc): never a valid `DurabilityPolicy` string, stripped out here into
/// `TopicOptions::durability_reset_to_class` instead of being parsed.
const DURABILITY_AUTO_SENTINEL: &str = "auto";

fn topic_options_from_wire(w: BusTopicOptionsWire) -> Result<topics::TopicOptions, ProtocolError> {
    let durability_reset_to_class = w.durability.as_deref() == Some(DURABILITY_AUTO_SENTINEL);
    let durability_wire = if durability_reset_to_class {
        None
    } else {
        w.durability
    };
    Ok(topics::TopicOptions {
        partitions: w.partitions,
        retention_ms: w.retention_ms,
        retention_bytes_per_partition: w.retention_bytes_per_partition,
        cleanup_policy: parse_opt(
            "cleanup_policy",
            w.cleanup_policy,
            topics::CleanupPolicy::parse,
        )?,
        delivery: parse_opt("delivery", w.delivery, topics::DeliveryMode::parse)?,
        idempotency_key: w.idempotency_key,
        dedup_window_ms: w.dedup_window_ms,
        max_delivery_attempts: w.max_delivery_attempts,
        retry_backoff_ms: w.retry_backoff_ms,
        schema_id: w.schema_id,
        validation: parse_opt("validation", w.validation, topics::ValidationMode::parse)?,
        content_type: w.content_type,
        replication_factor: w.replication_factor,
        acks: parse_opt("acks", w.acks, topics::Acks::parse)?,
        durability: parse_opt(
            "durability",
            durability_wire,
            topics::DurabilityPolicy::parse,
        )?,
        durability_class: parse_opt(
            "durability_class",
            w.durability_class,
            topics::DurabilityClass::parse,
        )?,
        durability_reset_to_class,
        max_inline_bytes: w.max_inline_bytes.map(|v| v as usize),
        compression: parse_opt(
            "compression",
            w.compression,
            topics::CompressionPolicy::parse,
        )?,
        description: w.description,
        created_by: None,
    })
}

/// `topic_config_to_wire` with the author's display name resolved.
async fn topic_to_wire(
    ctx: &HandlerContext,
    cfg: topics::TopicConfig,
) -> Result<BusTopicConfigWire, ProtocolError> {
    let db = ctx.state.db.clone();
    run_blocking(move || {
        let actors: Vec<String> = cfg.created_by.iter().cloned().collect();
        let labels = SubjectLabels::resolve(&db, &cfg.org_id, &[], &actors)?;
        Ok(topic_config_to_wire(&cfg, &labels))
    })
    .await
}

fn topic_config_to_wire(cfg: &topics::TopicConfig, labels: &SubjectLabels) -> BusTopicConfigWire {
    BusTopicConfigWire {
        description: cfg.description.clone(),
        created_by: cfg.created_by.clone(),
        created_by_label: cfg.created_by.as_deref().and_then(|a| labels.actor(a)),
        name: cfg.name.clone(),
        partitions: cfg.partitions,
        retention_ms: cfg.retention_ms,
        retention_bytes_per_partition: cfg.retention_bytes_per_partition,
        cleanup_policy: cfg.cleanup_policy.as_str().to_string(),
        delivery: cfg.delivery.as_str().to_string(),
        idempotency_key: cfg.idempotency_key.clone(),
        dedup_window_ms: cfg.dedup_window_ms,
        max_delivery_attempts: cfg.max_delivery_attempts,
        retry_backoff_ms: cfg.retry_backoff_ms,
        schema_id: cfg.schema_id.clone(),
        validation: cfg.validation.as_str().to_string(),
        content_type: cfg.content_type.clone(),
        replication_factor: cfg.replication_factor,
        acks: cfg.acks.as_str().to_string(),
        durability: cfg.durability.to_wire_string(),
        durability_class: cfg.durability_class().as_str().to_string(),
        durability_explicit: cfg.durability_explicit(),
        max_inline_bytes: cfg.max_inline_bytes as u64,
        compression: cfg.compression.as_str().to_string(),
        environment: cfg.environment.as_str().to_string(),
        created_at_ms: cfg.created_at_ms,
        updated_at_ms: cfg.updated_at_ms,
    }
}

fn topic_config_to_summary_wire(cfg: &topics::TopicConfig) -> BusTopicSummaryWire {
    BusTopicSummaryWire {
        name: cfg.name.clone(),
        partitions: cfg.partitions,
        retention_ms: cfg.retention_ms,
        replication_factor: cfg.replication_factor,
        acks: cfg.acks.as_str().to_string(),
        environment: cfg.environment.as_str().to_string(),
        cleanup_policy: cfg.cleanup_policy.as_str().to_string(),
        created_at_ms: cfg.created_at_ms,
        updated_at_ms: cfg.updated_at_ms,
        is_dlq: cfg.name.starts_with(dlq::DLQ_TOPIC_PREFIX),
        durability: cfg.durability.to_wire_string(),
        durability_class: cfg.durability_class().as_str().to_string(),
        durability_explicit: cfg.durability_explicit(),
        content_type: cfg.content_type.clone(),
        schema_id: cfg.schema_id.clone(),
    }
}

/// Display names for the ids the bus screens show - ACL/field-policy
/// subjects and the `created_by` of registry rows - resolved in Core like the
/// Analytics screen does, so the UI never titles a row with a bare id. Built
/// with one batched lookup per subject kind.
#[derive(Default)]
struct SubjectLabels {
    users: std::collections::HashMap<String, repository::UserNameRow>,
    /// `group_id -> (name, members inside the caller's organization)` - the
    /// same count the subject directory shows, so a picker and the access
    /// table never disagree about one group.
    groups: std::collections::HashMap<String, (String, i64)>,
    api_keys: std::collections::HashMap<String, String>,
    addons: std::collections::HashMap<String, String>,
}

/// `created_by` prefix of a REST registration (`api/bus_schema_rest.rs`).
const API_KEY_ACTOR_PREFIX: &str = "api_key:";

impl SubjectLabels {
    /// `subjects` are `(subject_type, subject_id)`; `actors` are
    /// `created_by`/audit actors (a user id, or `api_key:<uid>`). `org_id`
    /// scopes the member count of a group subject.
    fn resolve(
        db: &crate::db::DbPool,
        org_id: &str,
        subjects: &[(String, String)],
        actors: &[String],
    ) -> Result<Self, ProtocolError> {
        let mut user_ids = Vec::new();
        let mut group_ids = Vec::new();
        let mut addon_ids = Vec::new();
        let mut want_api_keys = false;
        for (kind, id) in subjects {
            match kind.as_str() {
                "user" => user_ids.push(id.clone()),
                "group" => group_ids.push(id.clone()),
                "addon" => addon_ids.push(id.clone()),
                "api_key" => want_api_keys = true,
                _ => {}
            }
        }
        for actor in actors {
            if actor.starts_with(API_KEY_ACTOR_PREFIX) {
                want_api_keys = true;
            } else {
                user_ids.push(actor.clone());
            }
        }
        let mut labels = SubjectLabels::default();
        if !user_ids.is_empty() {
            labels.users = repository::lookup_user_names(db, &user_ids)
                .map_err(|e| db_err("lookup_user_names", e))?;
        }
        if !group_ids.is_empty() {
            let org_members: std::collections::HashMap<String, i64> =
                repository::list_org_groups(db, org_id)
                    .map_err(|e| db_err("list_org_groups", e))?
                    .into_iter()
                    .map(|g| (g.id, g.member_count))
                    .collect();
            labels.groups = repository::lookup_group_info(db, &group_ids)
                .map_err(|e| db_err("lookup_group_info", e))?
                .into_iter()
                .map(|(id, (name, _))| {
                    let members = org_members.get(&id).copied().unwrap_or(0);
                    (id, (name, members))
                })
                .collect();
        }
        if !addon_ids.is_empty() {
            labels.addons = repository::lookup_addon_names(db, &addon_ids)
                .map_err(|e| db_err("lookup_addon_names", e))?;
        }
        if want_api_keys {
            labels.api_keys = repository::list_api_keys(db)
                .map_err(|e| db_err("list_api_keys", e))?
                .into_iter()
                .map(|k| (k.uid, k.name))
                .collect();
        }
        Ok(labels)
    }

    /// `display_name`, else `username` - never the e-mail address, which
    /// Analytics' `user_presentation` falls back to: these labels reach
    /// callers with nothing more than `bus.read` (ACL list, the topic's
    /// administrators shown to a non-admin, schema authors).
    fn user(&self, id: &str) -> Option<String> {
        let row = self.users.get(id)?;
        [&row.display_name, &row.username]
            .into_iter()
            .find(|v| !v.is_empty())
            .cloned()
    }

    /// `(label, member_count)` of one ACL/field-policy subject.
    fn subject(&self, subject_type: &str, subject_id: &str) -> (Option<String>, Option<u32>) {
        match subject_type {
            "user" => (self.user(subject_id), None),
            "group" => match self.groups.get(subject_id) {
                Some((name, members)) => (
                    Some(name.clone()),
                    Some(u32::try_from(*members).unwrap_or(0)),
                ),
                None => (None, None),
            },
            "api_key" => (self.api_keys.get(subject_id).cloned(), None),
            "addon" => (self.addons.get(subject_id).cloned(), None),
            _ => (None, None),
        }
    }

    fn actor(&self, actor: &str) -> Option<String> {
        match actor.strip_prefix(API_KEY_ACTOR_PREFIX) {
            Some(uid) => self.api_keys.get(uid).cloned(),
            None => self.user(actor),
        }
    }
}

/// Heuristic BlobRef detector (PLAN §2.4/§6.2 D11): `true` iff `payload`
/// parses as a JSON object carrying (at least) the four
/// `flow_engine::blob_store::BlobRef` fields. No M1 producer in this repo
/// actually emits one yet (that is M3a's `bus_publish` flow block) - this
/// exists so a preview never re-inlines a large blob's bytes SHOULD a
/// future producer (an addon via M3b host functions, or a hand-rolled
/// in-process publisher) already write one, rather than silently treating
/// it like any other payload.
fn looks_like_blob_ref(payload: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return false;
    };
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.get("id").is_some_and(|v| v.is_string())
        && obj.get("size_bytes").is_some_and(|v| v.is_u64())
        && obj.get("mime").is_some_and(|v| v.is_string())
        && obj.get("sha256").is_some_and(|v| v.is_string())
}

fn headers_to_wire(headers: &[(Bytes, Bytes)]) -> Vec<BusHeaderWire> {
    headers
        .iter()
        .map(|(k, v)| BusHeaderWire {
            key: String::from_utf8_lossy(k).into_owned(),
            value: v.to_vec(),
        })
        .collect()
}

fn record_to_preview(rv: &bus::FetchedRecordMeta) -> BusMessagePreviewWire {
    let is_blob_ref = looks_like_blob_ref(&rv.payload);
    let (payload_preview, truncated) = if is_blob_ref {
        (rv.payload.to_vec(), false)
    } else if rv.payload.len() > PREVIEW_MAX_BYTES {
        (rv.payload[..PREVIEW_MAX_BYTES].to_vec(), true)
    } else {
        (rv.payload.to_vec(), false)
    };
    BusMessagePreviewWire {
        partition: rv.partition,
        offset: rv.offset,
        timestamp_ms: rv.timestamp_ms,
        key: rv.key.as_deref().map(|k| k.to_vec()).unwrap_or_default(),
        headers: headers_to_wire(&rv.headers),
        payload_preview,
        is_blob_ref,
        truncated,
        schema_ref_id: rv.schema_id,
    }
}

fn record_to_dlq_wire(rv: &bus::FetchedRecordMeta) -> BusDlqRecordWire {
    let is_blob_ref = looks_like_blob_ref(&rv.payload);
    let (payload_preview, truncated) = if is_blob_ref {
        (rv.payload.to_vec(), false)
    } else if rv.payload.len() > PREVIEW_MAX_BYTES {
        (rv.payload[..PREVIEW_MAX_BYTES].to_vec(), true)
    } else {
        (rv.payload.to_vec(), false)
    };
    BusDlqRecordWire {
        partition: rv.partition,
        offset: rv.offset,
        timestamp_ms: rv.timestamp_ms,
        key: rv.key.as_deref().map(|k| k.to_vec()).unwrap_or_default(),
        headers: headers_to_wire(&rv.headers),
        payload_preview,
        is_blob_ref,
        truncated,
        schema_ref_id: rv.schema_id,
    }
}

/// Builds the per-partition starting-offset map `peek_topic` reads from a
/// `MessagesBrowseRequest`/`DlqListRequest` (follow-up toru P task 1):
/// `from_offsets` wins whenever it is non-empty (a partition it does not
/// list still starts at its own earliest retained offset, NOT at the legacy
/// scalar); otherwise the legacy scalar `from_offset`, if present, applies
/// to every partition (the exact behavior a client built before
/// `from_offsets` existed already gets); an empty map (both absent) means
/// "every partition from its own earliest retained offset".
fn resolve_partition_starts(
    from_offset: Option<u64>,
    from_offsets: &[BusPartitionOffsetWire],
    partitions: u32,
) -> std::collections::HashMap<u32, u64> {
    if !from_offsets.is_empty() {
        return from_offsets
            .iter()
            .map(|o| (o.partition, o.offset))
            .collect();
    }
    match from_offset {
        Some(start) => (0..partitions).map(|p| (p, start)).collect(),
        None => std::collections::HashMap::new(),
    }
}

/// Server-side partition filter for `MessagesBrowseRequest`/`DlqListRequest`
/// (R3-2 follow-up, `KRYTYK-M1-R3.md`): `Some(p)` must already have been
/// checked against the topic's partition count by
/// `validate_partition_filter` before this runs, so `peek_topic` itself
/// never rejects `p` - it only decides which partition(s) to iterate.
///
/// Validates `partition` (if present) against `partitions` (the topic's
/// actual partition count) and returns the STABLE wire error code
/// `bus.partition_out_of_range` on a miss - kept as its own code (rather
/// than folded into the generic `bus.invalid_argument` `BusService::peek`
/// itself would raise for the same condition) because the UI needs to
/// distinguish "you asked for a partition that does not exist" from every
/// other `InvalidArgument` this family of requests can produce.
fn validate_partition_filter(
    partition: Option<u32>,
    partitions: u32,
    topic: &str,
) -> Result<(), ProtocolError> {
    if let Some(p) = partition {
        if p >= partitions {
            return Err(ProtocolError::bad_request(format!(
                "bus.partition_out_of_range: partition {p} out of range for topic '{topic}' ({partitions} partition(s))"
            )));
        }
    }
    Ok(())
}

/// Shared read-only fetch behind `MessagesBrowse`/`DlqList` (follow-up toru
/// P task 1): calls `BusService::peek` once per partition - no throwaway
/// consumer, no `bus_groups` row, no per-message audit duplication (`peek`
/// audits `bus.messages.browse` itself) - and merges the results in
/// partition order, spending `limit`'s total record budget partition by
/// partition until it runs out. A partition absent from `starts` reads from
/// its OWN earliest retained offset: `peek` at offset 0 is retried at the
/// engine-reported `earliest` on `OffsetOutOfRange` (retention has moved
/// the floor past 0), but only when the caller did not explicitly ask for
/// offset 0 on that partition - an EXPLICIT out-of-range request still
/// fails loudly, exactly like `peek` already does for a caller that opens a
/// real consumer.
///
/// `partition_filter` (R3-2 follow-up): `Some(p)` restricts the whole read
/// to that single partition - the caller MUST have already validated `p`
/// against `partitions` via `validate_partition_filter`. `None` keeps the
/// original "walk every partition in order" behavior unchanged.
///
/// `correlation_id` (TB-02) keeps only the records stamped with it, through
/// `BusService::peek_filtered_within`'s bounded scan: the scan allowance is
/// one budget for the whole request, spent across partitions in order, and
/// each partition's `next_offset` is how far its scan got (its start when the
/// budget ran out before it), so a short page is not the end of the data.
fn peek_topic(
    bctx: &BusCallContext,
    topic: &str,
    partitions: u32,
    starts: &std::collections::HashMap<u32, u64>,
    limit: u32,
    partition_filter: Option<u32>,
    correlation_id: Option<&str>,
) -> Result<
    (
        Vec<bus::FetchedRecordMeta>,
        bool,
        u64,
        Vec<BusBrowsePartitionInfoWire>,
    ),
    ProtocolError,
> {
    let mut limit_left = limit.clamp(1, BROWSE_MAX_RECORDS) as usize;
    let svc = instance_service(&bctx.instance_id)?;
    let mut all_records = Vec::new();
    let partition_range: Vec<u32> = match partition_filter {
        Some(p) => vec![p],
        None => (0..partitions).collect(),
    };
    let mut partitions_wire = Vec::with_capacity(partition_range.len());
    let mut any_has_more = false;
    let mut max_next_offset = 0u64;
    let mut budget = bus::ScanBudget::default();

    for partition in partition_range {
        if limit_left == 0 {
            break;
        }
        let requested_start = starts.get(&partition).copied();
        let start = requested_start.unwrap_or(0);
        let result = match svc.peek_filtered_within(
            bctx,
            topic,
            partition,
            start,
            limit_left,
            bus::PEEK_MAX_BYTES,
            correlation_id,
            &mut budget,
        ) {
            Ok(r) => r,
            Err(BusServiceError::Engine(tentaflow_bus::BusError::OffsetOutOfRange {
                earliest,
                ..
            })) if requested_start.is_none() => svc
                .peek_filtered_within(
                    bctx,
                    topic,
                    partition,
                    earliest,
                    limit_left,
                    bus::PEEK_MAX_BYTES,
                    correlation_id,
                    &mut budget,
                )
                .map_err(map_bus_error)?,
            Err(e) => return Err(map_bus_error(e)),
        };
        // A filtered scan resumes where it stopped examining records, which
        // is past the last MATCH (and past `start` even with no match).
        let next_offset = result.next_offset.unwrap_or_else(|| {
            result
                .records
                .iter()
                .map(|r| r.offset + 1)
                .max()
                .unwrap_or_else(|| start.max(result.earliest_offset))
        });
        let has_more = next_offset < result.high_watermark;
        any_has_more |= has_more;
        max_next_offset = max_next_offset.max(next_offset);
        limit_left = limit_left.saturating_sub(result.records.len());
        partitions_wire.push(BusBrowsePartitionInfoWire {
            partition,
            earliest_offset: result.earliest_offset,
            high_watermark: result.high_watermark,
            next_offset,
            has_more,
            from_replica: result.from_replica,
        });
        all_records.extend(result.records);
    }
    Ok((all_records, any_has_more, max_next_offset, partitions_wire))
}

/// `DlqListRequest { newest_first: true }`: pages a DLQ BACKWARDS, newest
/// arrival first, over the records still waiting - a record retried or
/// discarded (`dlq_discarded_offsets`) is skipped, so a page is never short
/// or empty only because the newest records were already handled. `ends`
/// holds each partition's EXCLUSIVE upper bound (a partition absent from
/// it starts at its high watermark). Each partition is read lazily, newest
/// first, in chunks of `ceil(limit / partitions)` waiting records located
/// from the handled set alone and read as ranges of waiting offsets
/// (`BusService::peek_runs`, payloads cut to a preview as they are read),
/// and a partition is read again only when its chunk ran out - so one page
/// reads at most `limit + partitions * chunk` records, whatever the number
/// of partitions or of handled records between the waiting ones. The
/// partitions' heads are merged by always taking the one with the latest
/// `dlq::arrival_ms`, and the merge stops at `limit`. Taking only heads
/// means what a partition contributed is always the run of waiting records
/// just below its bound, so its `next_offset` (the lowest offset taken, or
/// the unchanged bound) is the exact bound of the next page: no record is
/// skipped or repeated across pages even when two partitions' arrival
/// clocks interleave - provided the next page names EVERY partition's
/// `next_offset`, also of a partition with nothing left (`has_more` false).
/// `has_more` says whether a waiting record is left below that bound. The
/// top-level `next_offset` is the lowest per-partition one.
fn peek_dlq_newest_first(
    bctx: &BusCallContext,
    dlq_topic: &str,
    partitions: u32,
    ends: &std::collections::HashMap<u32, u64>,
    limit: u32,
    partition_filter: Option<u32>,
) -> Result<
    (
        Vec<bus::FetchedRecordMeta>,
        bool,
        u64,
        Vec<BusBrowsePartitionInfoWire>,
    ),
    ProtocolError,
> {
    let limit = limit.clamp(1, BROWSE_MAX_RECORDS) as usize;
    let svc = instance_service(&bctx.instance_id)?;
    let partition_range: Vec<u32> = match partition_filter {
        Some(p) => vec![p],
        None => (0..partitions).collect(),
    };

    struct Window {
        partition: u32,
        earliest: u64,
        high_watermark: u64,
        from_replica: bool,
        end: u64,
        handled: std::collections::BTreeSet<u64>,
        /// Read, not yet taken; offset-descending.
        records: std::collections::VecDeque<bus::FetchedRecordMeta>,
        /// Exclusive bound of what has not been read yet.
        unread_below: u64,
        taken_low: Option<u64>,
    }
    impl Window {
        /// Reads the next `chunk` waiting records below `unread_below`.
        fn refill(
            &mut self,
            svc: &bus::BusService,
            bctx: &BusCallContext,
            dlq_topic: &str,
            chunk: usize,
        ) -> Result<(), ProtocolError> {
            let runs = waiting_runs(
                self.earliest,
                self.unread_below,
                &self.handled,
                chunk,
                RunsFrom::Newest,
            );
            let Some(lowest) = runs.first().map(|r| r.start) else {
                self.unread_below = self.earliest;
                return Ok(());
            };
            let mut read = svc
                .peek_runs(
                    bctx,
                    dlq_topic,
                    self.partition,
                    &runs,
                    PREVIEW_MAX_BYTES + 1,
                )
                .map_err(map_bus_error)?
                .records;
            read.sort_by(|a, b| b.offset.cmp(&a.offset));
            self.records.extend(read);
            self.unread_below = lowest;
            Ok(())
        }
    }
    let chunk = limit.div_ceil(partition_range.len().max(1));
    let mut windows = Vec::with_capacity(partition_range.len());
    for partition in partition_range {
        let window = svc
            .read_window(bctx, dlq_topic, partition)
            .map_err(map_bus_error)?;
        let handled: std::collections::BTreeSet<u64> = svc
            .dlq_discarded_offsets(bctx, dlq_topic, partition)
            .map_err(map_bus_error)?
            .into_iter()
            .collect();
        let end = ends
            .get(&partition)
            .copied()
            .unwrap_or(window.high_watermark)
            .min(window.high_watermark);
        windows.push(Window {
            partition,
            earliest: window.earliest_offset,
            high_watermark: window.high_watermark,
            from_replica: window.from_replica,
            end,
            handled,
            records: std::collections::VecDeque::new(),
            unread_below: end,
            taken_low: None,
        });
    }

    let arrival = |r: &bus::FetchedRecordMeta| dlq::arrival_ms(&r.headers, r.timestamp_ms);
    let mut out = Vec::with_capacity(limit);
    while out.len() < limit {
        // A partition with nothing read but something left must show its
        // head before the merge picks: otherwise a newer record of it could
        // be passed over.
        for w in windows.iter_mut() {
            if w.records.is_empty() && w.unread_below > w.earliest {
                w.refill(&svc, bctx, dlq_topic, chunk)?;
            }
        }
        let Some(next) = windows
            .iter_mut()
            .filter(|w| !w.records.is_empty())
            .max_by_key(|w| w.records.front().map(arrival))
        else {
            break;
        };
        let record = next.records.pop_front().expect("filtered on non-empty");
        next.taken_low = Some(record.offset);
        out.push(record);
    }

    let mut partitions_wire = Vec::with_capacity(windows.len());
    let mut any_has_more = false;
    let mut lowest_next = u64::MAX;
    for w in &windows {
        let next_offset = w.taken_low.unwrap_or(w.end);
        let has_more =
            !waiting_runs(w.earliest, next_offset, &w.handled, 1, RunsFrom::Newest).is_empty();
        any_has_more |= has_more;
        lowest_next = lowest_next.min(next_offset);
        partitions_wire.push(BusBrowsePartitionInfoWire {
            partition: w.partition,
            earliest_offset: w.earliest,
            high_watermark: w.high_watermark,
            next_offset,
            has_more,
            from_replica: w.from_replica,
        });
    }
    let next_offset = if windows.is_empty() { 0 } else { lowest_next };
    Ok((out, any_has_more, next_offset, partitions_wire))
}

/// Which end of a range `waiting_runs` collects from.
#[derive(Clone, Copy)]
enum RunsFrom {
    Oldest,
    Newest,
}

/// The ranges (ascending, disjoint) of `from..to` that hold its `want`
/// waiting offsets - those not in `handled` - nearest `to` (`Newest`) or
/// nearest `from` (`Oldest`); fewer when the range holds fewer. Walks the
/// handled markers between them, never the log, so a caller reads exactly
/// the waiting records it asked for (`BusService::peek_runs`).
fn waiting_runs(
    from: u64,
    to: u64,
    handled: &std::collections::BTreeSet<u64>,
    want: usize,
    runs_from: RunsFrom,
) -> Vec<std::ops::Range<u64>> {
    let mut runs = Vec::new();
    let mut left = want as u64;
    if from >= to || left == 0 {
        return runs;
    }
    match runs_from {
        RunsFrom::Newest => {
            let mut hi = to;
            for &h in handled.range(from..to).rev() {
                if left == 0 {
                    break;
                }
                if h + 1 < hi {
                    let lo = (h + 1).max(hi.saturating_sub(left));
                    runs.push(lo..hi);
                    left -= hi - lo;
                }
                hi = h;
            }
            if left > 0 && from < hi {
                runs.push(from.max(hi.saturating_sub(left))..hi);
            }
            runs.reverse();
        }
        RunsFrom::Oldest => {
            let mut lo = from;
            for &h in handled.range(from..to) {
                if left == 0 {
                    break;
                }
                if lo < h {
                    let hi = h.min(lo + left);
                    runs.push(lo..hi);
                    left -= hi - lo;
                }
                lo = h + 1;
            }
            if left > 0 && lo < to {
                runs.push(lo..to.min(lo + left));
            }
        }
    }
    runs
}

/// Drops every record in `records` (already fetched from `dlq_topic` via
/// `peek_topic`) that `BusService::dlq_discard` has marked handled - the
/// `DlqList`/`DlqRetryAll` half of M1-R2 review N-5, coordinator decision 2.
/// `BusService::peek` itself deliberately stays unaware of discard state
/// (`dlq_discard`'s own doc): it also backs `MessagesBrowse`, which never
/// reads a DLQ topic through this path, so discard-filtering belongs here,
/// one layer up, not inside `peek`. Calls `BusService::dlq_discarded_offsets`
/// once per DISTINCT partition present in `records`, not once per record.
fn filter_out_discarded(
    bctx: &BusCallContext,
    dlq_topic: &str,
    records: Vec<bus::FetchedRecordMeta>,
) -> Result<Vec<bus::FetchedRecordMeta>, ProtocolError> {
    let svc = instance_service(&bctx.instance_id)?;
    let mut discarded_by_partition: std::collections::HashMap<u32, std::collections::HashSet<u64>> =
        std::collections::HashMap::new();
    let mut out = Vec::with_capacity(records.len());
    for rv in records {
        if let std::collections::hash_map::Entry::Vacant(e) =
            discarded_by_partition.entry(rv.partition)
        {
            let discarded = svc
                .dlq_discarded_offsets(bctx, dlq_topic, rv.partition)
                .map_err(map_bus_error)?;
            e.insert(discarded);
        }
        if !discarded_by_partition[&rv.partition].contains(&rv.offset) {
            out.push(rv);
        }
    }
    Ok(out)
}

// =============================================================================
// bus_dispatch - #[policy(UserSession)]
//
// plan-app-platform §4.2/§7 W7: the former `bus_dispatch_admin` (site-Admin
// session tier, `#[policy(Admin)]`) is GONE - every admin variant listed in
// the old `register_bus_admin_variant!` block below now routes through
// THIS function at `UserSession` tier and is gated by `gate_admin` in its
// own handler body (the double lock: instance-matrix `bus.admin` AND the
// caller's org Admin role). This is a real session-tier change, not just a
// file move: an admin action no longer requires a site-admin SESSION, it
// requires the matrix grant + the org role, both scoped to the addressed
// instance/org - see `gate_admin`'s doc for why that is at least as strong
// and strictly more auditable per instance.
// =============================================================================

#[handler(variant = "BusBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn bus_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let envelope = match req {
        MessageBody::BusBody(e) => e,
        _ => return Err(ProtocolError::bad_request("expected BusBody")),
    };
    let instance_id = envelope.instance_id.as_str();
    let payload: BusPayload = match &envelope.payload {
        BusPayload::TopicListRequest => topic_list_v1(ctx, instance_id).await?,
        BusPayload::TopicCreateRequest { name, options } => {
            topic_create_v1(ctx, instance_id, name.clone(), options.clone()).await?
        }
        BusPayload::TopicUpdateRequest { name, options } => {
            topic_update_v1(ctx, instance_id, name.clone(), options.clone()).await?
        }
        BusPayload::TopicDeleteRequest { name } => {
            topic_delete_v1(ctx, instance_id, name.clone()).await?
        }
        BusPayload::TopicDetailRequest { name } => {
            topic_detail_v1(ctx, instance_id, name.clone()).await?
        }
        BusPayload::GroupListRequest => group_list_v1(ctx, instance_id).await?,
        BusPayload::GroupDetailRequest { group, topic } => {
            group_detail_v1(ctx, instance_id, group.clone(), topic.clone()).await?
        }
        BusPayload::GroupPauseRequest { group, topic } => {
            group_pause_v1(ctx, instance_id, group.clone(), topic.clone()).await?
        }
        BusPayload::GroupResumeRequest { group, topic } => {
            group_resume_v1(ctx, instance_id, group.clone(), topic.clone()).await?
        }
        BusPayload::OffsetResetRequest {
            group,
            topic,
            partition,
            mode,
        } => {
            offset_reset_v1(
                ctx,
                instance_id,
                group.clone(),
                topic.clone(),
                *partition,
                *mode,
            )
            .await?
        }
        BusPayload::MessagesBrowseRequest {
            topic,
            from_offset,
            from_offsets,
            limit,
            partition,
            correlation_id,
        } => {
            messages_browse_v1(
                ctx,
                instance_id,
                topic.clone(),
                *from_offset,
                from_offsets.clone(),
                *limit,
                *partition,
                correlation_id.clone(),
            )
            .await?
        }
        BusPayload::DlqListRequest {
            source_topic,
            from_offset,
            from_offsets,
            limit,
            partition,
            newest_first,
        } => {
            dlq_list_v1(
                ctx,
                instance_id,
                source_topic.clone(),
                *from_offset,
                from_offsets.clone(),
                *limit,
                *partition,
                *newest_first,
            )
            .await?
        }
        BusPayload::DlqRetryRequest {
            source_topic,
            partition,
            offset,
        } => dlq_retry_v1(ctx, instance_id, source_topic.clone(), *partition, *offset).await?,
        BusPayload::DlqDiscardRequest {
            source_topic,
            partition,
            offset,
        } => dlq_discard_v1(ctx, instance_id, source_topic.clone(), *partition, *offset).await?,
        BusPayload::DlqRetryAllRequest {
            source_topic,
            max_records,
        } => dlq_retry_all_v1(ctx, instance_id, source_topic.clone(), *max_records).await?,
        BusPayload::AclListRequest { topic } => {
            acl_list_v1(ctx, instance_id, topic.clone()).await?
        }
        BusPayload::AclSetRequest {
            topic,
            subject_type,
            subject_id,
            access_level,
            action,
        } => {
            acl_set_v1(
                ctx,
                instance_id,
                topic.clone(),
                subject_type.clone(),
                subject_id.clone(),
                access_level.clone(),
                action.clone(),
            )
            .await?
        }
        BusPayload::FieldPolicyListRequest { topic } => {
            field_policy_list_v1(ctx, instance_id, topic.clone()).await?
        }
        BusPayload::FieldPolicySetRequest {
            topic,
            subject_type,
            subject_id,
            direction,
            fields,
            required_fields,
            masked_fields,
            hashed_fields,
            expected_updated_at_ms,
            expect_absent,
        } => {
            field_policy_set_v1(
                ctx,
                instance_id,
                topic.clone(),
                subject_type.clone(),
                subject_id.clone(),
                direction.clone(),
                fields.clone(),
                required_fields.clone(),
                masked_fields.clone(),
                hashed_fields.clone(),
                *expected_updated_at_ms,
                *expect_absent,
            )
            .await?
        }
        BusPayload::FieldPolicyDeleteRequest {
            topic,
            subject_type,
            subject_id,
            direction,
            expected_updated_at_ms,
        } => {
            field_policy_delete_v1(
                ctx,
                instance_id,
                topic.clone(),
                subject_type.clone(),
                subject_id.clone(),
                direction.clone(),
                *expected_updated_at_ms,
            )
            .await?
        }
        BusPayload::StatsSnapshotRequest => stats_snapshot_v1(ctx, instance_id).await?,
        BusPayload::CapabilitiesRequest => capabilities_v1(ctx, instance_id).await?,
        BusPayload::QuotaGetRequest => quota_get_v1(ctx, instance_id)?,
        BusPayload::QuotaSetRequest {
            max_topics,
            max_partitions,
            max_bytes_total,
            produce_msgs_per_sec,
            produce_bytes_per_sec,
            max_groups,
        } => quota_set_v1(
            ctx,
            instance_id,
            *max_topics,
            *max_partitions,
            *max_bytes_total,
            *produce_msgs_per_sec,
            *produce_bytes_per_sec,
            *max_groups,
        )?,
        BusPayload::ReplicaListRequest { topic } => {
            replica_list_v1(ctx, instance_id, topic.clone()).await?
        }
        BusPayload::ReassignRequest {
            topic,
            partition,
            replicas,
        } => {
            replica_reassign_v1(
                ctx,
                instance_id,
                topic.clone(),
                *partition,
                replicas.clone(),
            )
            .await?
        }
        BusPayload::LeaderTransferRequest {
            topic,
            partition,
            target_node_id,
        } => {
            leader_transfer_v1(
                ctx,
                instance_id,
                topic.clone(),
                *partition,
                target_node_id.clone(),
            )
            .await?
        }
        BusPayload::LeaderBalancePlanRequest { topic } => {
            leader_balance_plan_v1(ctx, instance_id, topic.clone()).await?
        }
        BusPayload::LeaderBalanceApplyRequest { moves } => {
            leader_balance_apply_v1(ctx, instance_id, moves.clone()).await?
        }
        BusPayload::SchemaSubjectListRequest {} => schema_subject_list_v1(ctx, instance_id).await?,
        BusPayload::SchemaVersionListRequest { subject } => {
            schema_version_list_v1(ctx, instance_id, subject.clone()).await?
        }
        BusPayload::SchemaGetRequest { subject, version } => {
            schema_get_v1(ctx, instance_id, subject.clone(), *version).await?
        }
        BusPayload::SchemaDerivedGetRequest {
            subject,
            version,
            topic,
            subject_type,
            subject_id,
            direction,
        } => {
            schema_derived_get_v1(
                ctx,
                instance_id,
                subject.clone(),
                *version,
                topic.clone(),
                subject_type.clone(),
                subject_id.clone(),
                direction.clone(),
            )
            .await?
        }
        BusPayload::SchemaForRecordGetRequest {
            topic,
            schema_ref_id,
        } => schema_for_record_get_v1(ctx, instance_id, topic.clone(), *schema_ref_id).await?,
        BusPayload::SchemaFieldsGetRequest { subject, version } => {
            schema_fields_get_v1(ctx, instance_id, subject.clone(), *version).await?
        }
        BusPayload::SchemaRegisterRequest {
            subject,
            schema_type,
            schema_text,
            compatibility,
        } => {
            schema_register_v1(
                ctx,
                instance_id,
                subject.clone(),
                schema_type.clone(),
                schema_text.clone(),
                compatibility.clone(),
            )
            .await?
        }
        BusPayload::SchemaCompatibilitySetRequest {
            subject,
            compatibility,
        } => {
            schema_compatibility_set_v1(ctx, instance_id, subject.clone(), compatibility.clone())
                .await?
        }
        BusPayload::SchemaDeleteRequest {
            subject,
            version,
            deprecate_only,
        } => schema_delete_v1(ctx, instance_id, subject.clone(), *version, *deprecate_only).await?,
        BusPayload::LagHistoryRequest {
            topic,
            group,
            since_ms,
        } => lag_history_v1(ctx, instance_id, topic.clone(), group.clone(), *since_ms).await?,
        BusPayload::OffsetForTimestampRequest {
            topic,
            partition,
            ts_ms,
        } => offset_for_timestamp_v1(ctx, instance_id, topic.clone(), *partition, *ts_ms).await?,
        BusPayload::SubjectDirectoryRequest { kind, query } => {
            subject_directory_v1(ctx, instance_id, kind.clone(), query.clone()).await?
        }
        BusPayload::BridgeListRequest {} => bridge::bridge_list_v1(ctx, instance_id).await?,
        BusPayload::BridgeGetRequest { bridge_id } => {
            bridge::bridge_get_v1(ctx, instance_id, bridge_id.clone()).await?
        }
        BusPayload::BridgeCreateRequest {
            config,
            confirm_unencrypted,
        } => {
            bridge::bridge_create_v1(ctx, instance_id, config.clone(), *confirm_unencrypted).await?
        }
        BusPayload::BridgeUpdateRequest {
            bridge_id,
            config,
            expected_updated_at_ms,
            confirm_unencrypted,
        } => {
            bridge::bridge_update_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                config.clone(),
                *expected_updated_at_ms,
                *confirm_unencrypted,
            )
            .await?
        }
        BusPayload::BridgeDeleteRequest {
            bridge_id,
            confirm_name,
        } => {
            bridge::bridge_delete_v1(ctx, instance_id, bridge_id.clone(), confirm_name.clone())
                .await?
        }
        BusPayload::BridgeSetEnabledRequest { bridge_id, enabled } => {
            bridge::bridge_set_enabled_v1(ctx, instance_id, bridge_id.clone(), *enabled).await?
        }
        BusPayload::BridgeKeySetActiveRequest { bridge_id, active } => {
            bridge::bridge_key_set_active_v1(ctx, instance_id, bridge_id.clone(), *active).await?
        }
        BusPayload::BridgeCursorResetRequest {
            bridge_id,
            route_id,
            to,
            at_ms,
        } => {
            bridge::bridge_cursor_reset_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                route_id.clone(),
                to.clone(),
                *at_ms,
            )
            .await?
        }
        BusPayload::BridgeSecretSetRequest {
            bridge_id,
            name,
            value,
        } => {
            bridge::bridge_secret_set_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                name.clone(),
                value.clone(),
            )
            .await?
        }
        BusPayload::BridgeSecretClearRequest { bridge_id, name } => {
            bridge::bridge_secret_clear_v1(ctx, instance_id, bridge_id.clone(), name.clone())
                .await?
        }
        BusPayload::BridgeRouteSetRequest {
            bridge_id,
            route,
            expected_updated_at_ms,
        } => {
            bridge::bridge_route_set_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                route.clone(),
                *expected_updated_at_ms,
            )
            .await?
        }
        BusPayload::BridgeRouteRemoveRequest {
            bridge_id,
            route_id,
            expected_updated_at_ms,
        } => {
            bridge::bridge_route_remove_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                route_id.clone(),
                *expected_updated_at_ms,
            )
            .await?
        }
        BusPayload::BridgeStatusRequest {
            bridge_id,
            include_history,
            include_journal,
        } => {
            bridge::bridge_status_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                *include_history,
                *include_journal,
            )
            .await?
        }
        BusPayload::BridgeTestRequest {
            bridge_id,
            draft,
            secrets,
        } => {
            bridge::bridge_test_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                draft.clone(),
                secrets.clone(),
            )
            .await?
        }
        BusPayload::FieldHashKeyInfoRequest {} => field_hash_key_info_v1(ctx, instance_id).await?,
        BusPayload::FieldHashKeyRotateRequest {
            expected_key_version,
        } => field_hash_key_rotate_v1(ctx, instance_id, *expected_key_version).await?,
        BusPayload::FieldPolicyPreviewRequest {
            topic,
            partition,
            offset,
            subject_type,
            subject_id,
        } => {
            field_policy_preview_v1(
                ctx,
                instance_id,
                topic.clone(),
                *partition,
                *offset,
                subject_type.clone(),
                subject_id.clone(),
            )
            .await?
        }

        BusPayload::TopicListResponse { .. }
        | BusPayload::TopicCreateResponse { .. }
        | BusPayload::TopicUpdateResponse { .. }
        | BusPayload::TopicDeleteResponse
        | BusPayload::TopicDetailResponse { .. }
        | BusPayload::GroupListResponse { .. }
        | BusPayload::GroupDetailResponse { .. }
        | BusPayload::GroupPauseResponse
        | BusPayload::GroupResumeResponse
        | BusPayload::MessagesBrowseResponse { .. }
        | BusPayload::DlqListResponse { .. }
        | BusPayload::DlqRetryResponse { .. }
        | BusPayload::DlqDiscardResponse
        | BusPayload::DlqRetryAllResponse { .. }
        | BusPayload::AclListResponse { .. }
        | BusPayload::StatsSnapshotResponse { .. }
        | BusPayload::CapabilitiesResponse { .. }
        | BusPayload::ReplicaListResponse { .. }
        | BusPayload::OffsetResetResponse { .. }
        | BusPayload::AclSetResponse
        | BusPayload::FieldPolicyListResponse { .. }
        | BusPayload::FieldPolicySetResponse
        | BusPayload::FieldPolicyDeleteResponse
        | BusPayload::QuotaGetResponse { .. }
        | BusPayload::QuotaSetResponse { .. }
        | BusPayload::ReassignResponse { .. }
        | BusPayload::LeaderTransferResponse { .. }
        | BusPayload::LeaderBalancePlanResponse { .. }
        | BusPayload::LeaderBalanceApplyResponse { .. }
        | BusPayload::SchemaSubjectListResponse { .. }
        | BusPayload::SchemaVersionListResponse { .. }
        | BusPayload::SchemaGetResponse { .. }
        | BusPayload::SchemaDerivedGetResponse { .. }
        | BusPayload::SchemaForRecordGetResponse { .. }
        | BusPayload::SchemaFieldsGetResponse { .. }
        | BusPayload::SchemaRegisterResponse { .. }
        | BusPayload::SchemaCompatibilitySetResponse
        | BusPayload::SchemaDeleteResponse { .. }
        | BusPayload::LagHistoryResponse { .. }
        | BusPayload::OffsetForTimestampResponse { .. }
        | BusPayload::SubjectDirectoryResponse { .. }
        | BusPayload::FieldPolicyPreviewResponse { .. }
        | BusPayload::FieldHashKeyInfoResponse { .. }
        | BusPayload::FieldHashKeyRotateResponse { .. }
        | BusPayload::BridgeListResponse { .. }
        | BusPayload::BridgeGetResponse { .. }
        | BusPayload::BridgeCreateResponse { .. }
        | BusPayload::BridgeUpdateResponse { .. }
        | BusPayload::BridgeDeleteResponse { .. }
        | BusPayload::BridgeSetEnabledResponse { .. }
        | BusPayload::BridgeSecretSetResponse { .. }
        | BusPayload::BridgeSecretClearResponse { .. }
        | BusPayload::BridgeRouteSetResponse { .. }
        | BusPayload::BridgeRouteRemoveResponse { .. }
        | BusPayload::BridgeStatusResponse { .. }
        | BusPayload::BridgeTestResponse { .. }
        | BusPayload::BridgeKeySetActiveResponse { .. }
        | BusPayload::BridgeCursorResetResponse { .. } => {
            return Err(ProtocolError::bad_request(
                "variant is not routed through bus_dispatch (UserSession tier)",
            ))
        }
    };
    // Echo the SAME instance_id the request named (§3.1) - a client with
    // two open instance screens can attribute this response to the right
    // one without a second round trip.
    Ok(MessageBody::BusBody(tentaflow_protocol::BusEnvelope {
        instance_id: envelope.instance_id.clone(),
        payload,
    }))
}

macro_rules! register_bus_variant {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::UserSession,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_bus_dispatch,
            }
        }
    };
}

register_bus_variant!("BusTopicListRequest", "tentaflow_ws_handler_bus_topic_list");
register_bus_variant!(
    "BusTopicCreateRequest",
    "tentaflow_ws_handler_bus_topic_create"
);
register_bus_variant!(
    "BusTopicUpdateRequest",
    "tentaflow_ws_handler_bus_topic_update"
);
register_bus_variant!(
    "BusTopicDeleteRequest",
    "tentaflow_ws_handler_bus_topic_delete"
);
register_bus_variant!(
    "BusTopicDetailRequest",
    "tentaflow_ws_handler_bus_topic_detail"
);
register_bus_variant!("BusGroupListRequest", "tentaflow_ws_handler_bus_group_list");
register_bus_variant!(
    "BusGroupDetailRequest",
    "tentaflow_ws_handler_bus_group_detail"
);
register_bus_variant!(
    "BusGroupPauseRequest",
    "tentaflow_ws_handler_bus_group_pause"
);
register_bus_variant!(
    "BusGroupResumeRequest",
    "tentaflow_ws_handler_bus_group_resume"
);
register_bus_variant!(
    "BusMessagesBrowseRequest",
    "tentaflow_ws_handler_bus_messages_browse"
);
register_bus_variant!("BusDlqListRequest", "tentaflow_ws_handler_bus_dlq_list");
register_bus_variant!("BusDlqRetryRequest", "tentaflow_ws_handler_bus_dlq_retry");
register_bus_variant!(
    "BusDlqDiscardRequest",
    "tentaflow_ws_handler_bus_dlq_discard"
);
register_bus_variant!(
    "BusDlqRetryAllRequest",
    "tentaflow_ws_handler_bus_dlq_retry_all"
);
register_bus_variant!("BusAclListRequest", "tentaflow_ws_handler_bus_acl_list");
register_bus_variant!(
    "BusFieldPolicyListRequest",
    "tentaflow_ws_handler_bus_field_policy_list"
);
register_bus_variant!(
    "BusStatsSnapshotRequest",
    "tentaflow_ws_handler_bus_stats_snapshot"
);
register_bus_variant!(
    "BusCapabilitiesRequest",
    "tentaflow_ws_handler_bus_capabilities"
);
register_bus_variant!(
    "BusReplicaListRequest",
    "tentaflow_ws_handler_bus_replica_list"
);
register_bus_variant!(
    "BusLeaderBalancePlanRequest",
    "tentaflow_ws_handler_bus_leader_balance_plan"
);
register_bus_variant!(
    "BusLeaderBalanceApplyRequest",
    "tentaflow_ws_handler_bus_leader_balance_apply"
);
register_bus_variant!(
    "BusSchemaSubjectListRequest",
    "tentaflow_ws_handler_bus_schema_subject_list"
);
register_bus_variant!(
    "BusSchemaVersionListRequest",
    "tentaflow_ws_handler_bus_schema_version_list"
);
register_bus_variant!("BusSchemaGetRequest", "tentaflow_ws_handler_bus_schema_get");
register_bus_variant!(
    "BusSchemaDerivedGetRequest",
    "tentaflow_ws_handler_bus_schema_derived_get"
);
register_bus_variant!(
    "BusSchemaForRecordGetRequest",
    "tentaflow_ws_handler_bus_schema_for_record_get"
);
register_bus_variant!(
    "BusSchemaFieldsGetRequest",
    "tentaflow_ws_handler_bus_schema_fields_get"
);
register_bus_variant!(
    "BusLagHistoryRequest",
    "tentaflow_ws_handler_bus_lag_history"
);
register_bus_variant!(
    "BusOffsetForTimestampRequest",
    "tentaflow_ws_handler_bus_offset_for_timestamp"
);
register_bus_variant!(
    "BusSubjectDirectoryRequest",
    "tentaflow_ws_handler_bus_subject_directory"
);
register_bus_variant!(
    "BusFieldPolicyPreviewRequest",
    "tentaflow_ws_handler_bus_field_policy_preview"
);
register_bus_variant!(
    "BusFieldHashKeyInfoRequest",
    "tentaflow_ws_handler_bus_field_hash_key_info"
);
register_bus_variant!(
    "BusFieldHashKeyRotateRequest",
    "tentaflow_ws_handler_bus_field_hash_key_rotate"
);
register_bus_variant!(
    "BusBridgeListRequest",
    "tentaflow_ws_handler_bus_bridge_list"
);
register_bus_variant!(
    "BusBridgeGetRequest",
    "tentaflow_ws_handler_bus_bridge_get"
);
register_bus_variant!(
    "BusBridgeCreateRequest",
    "tentaflow_ws_handler_bus_bridge_create"
);
register_bus_variant!(
    "BusBridgeUpdateRequest",
    "tentaflow_ws_handler_bus_bridge_update"
);
register_bus_variant!(
    "BusBridgeDeleteRequest",
    "tentaflow_ws_handler_bus_bridge_delete"
);
register_bus_variant!(
    "BusBridgeSetEnabledRequest",
    "tentaflow_ws_handler_bus_bridge_set_enabled"
);
register_bus_variant!(
    "BusBridgeSecretSetRequest",
    "tentaflow_ws_handler_bus_bridge_secret_set"
);
register_bus_variant!(
    "BusBridgeSecretClearRequest",
    "tentaflow_ws_handler_bus_bridge_secret_clear"
);
register_bus_variant!(
    "BusBridgeRouteSetRequest",
    "tentaflow_ws_handler_bus_bridge_route_set"
);
register_bus_variant!(
    "BusBridgeRouteRemoveRequest",
    "tentaflow_ws_handler_bus_bridge_route_remove"
);
register_bus_variant!(
    "BusBridgeStatusRequest",
    "tentaflow_ws_handler_bus_bridge_status"
);
register_bus_variant!(
    "BusBridgeTestRequest",
    "tentaflow_ws_handler_bus_bridge_test"
);
register_bus_variant!(
    "BusBridgeKeySetActiveRequest",
    "tentaflow_ws_handler_bus_bridge_key_set_active"
);
register_bus_variant!(
    "BusBridgeCursorResetRequest",
    "tentaflow_ws_handler_bus_bridge_cursor_reset"
);

// plan-app-platform §4.2/§7 W7: the 11 variants formerly routed through
// `bus_dispatch_admin` (`#[policy(Admin)]`, site-Admin session tier) via
// `register_bus_admin_variant!` - that dispatch fn and macro are deleted;
// every one of these now runs at `UserSession` tier through `bus_dispatch`
// above and is gated by `gate_admin` inside its own handler body (§4.3
// table). Every caller already had a live route here BEFORE the admin fn
// was removed (`bus_dispatch`'s match arms above call each `_v1` handler
// directly), so this is a rename of the registration tier, not a new path.
register_bus_variant!(
    "BusOffsetResetRequest",
    "tentaflow_ws_handler_bus_offset_reset"
);
register_bus_variant!("BusAclSetRequest", "tentaflow_ws_handler_bus_acl_set");
register_bus_variant!(
    "BusFieldPolicySetRequest",
    "tentaflow_ws_handler_bus_field_policy_set"
);
register_bus_variant!(
    "BusFieldPolicyDeleteRequest",
    "tentaflow_ws_handler_bus_field_policy_delete"
);
register_bus_variant!("BusQuotaGetRequest", "tentaflow_ws_handler_bus_quota_get");
register_bus_variant!("BusQuotaSetRequest", "tentaflow_ws_handler_bus_quota_set");
register_bus_variant!(
    "BusReassignRequest",
    "tentaflow_ws_handler_bus_replica_reassign"
);
register_bus_variant!(
    "BusLeaderTransferRequest",
    "tentaflow_ws_handler_bus_leader_transfer"
);
register_bus_variant!(
    "BusSchemaRegisterRequest",
    "tentaflow_ws_handler_bus_schema_register"
);
register_bus_variant!(
    "BusSchemaCompatibilitySetRequest",
    "tentaflow_ws_handler_bus_schema_compatibility_set"
);
register_bus_variant!(
    "BusSchemaDeleteRequest",
    "tentaflow_ws_handler_bus_schema_delete"
);

// =============================================================================
// Topics
// =============================================================================

async fn topic_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let topics =
        run_blocking(move || topics::list_topics(&db, &instance, &org_id).map_err(map_bus_error))
            .await?;
    // The topics of the bridges are the broker's own: not for a user to see,
    // write to or delete (the authorizer refuses it all).
    let wire: Vec<BusTopicSummaryWire> = topics
        .iter()
        .filter(|topic| !topic.name.starts_with(topics::BRIDGE_TOPIC_PREFIX))
        .map(topic_config_to_summary_wire)
        .collect();
    Ok(BusPayload::TopicListResponse { topics: wire })
}

async fn topic_create_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    name: String,
    options: BusTopicOptionsWire,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let opts = topic_options_from_wire(options)?;
    let svc = g.svc.clone();
    let cfg =
        run_blocking(move || svc.create_topic(&bctx, &name, opts).map_err(map_bus_error)).await?;
    Ok(BusPayload::TopicCreateResponse {
        topic: topic_to_wire(ctx, cfg).await?,
    })
}

async fn topic_update_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    name: String,
    options: BusTopicOptionsWire,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let opts = topic_options_from_wire(options)?;
    let svc = g.svc.clone();
    let cfg =
        run_blocking(move || svc.update_topic(&bctx, &name, opts).map_err(map_bus_error)).await?;
    Ok(BusPayload::TopicUpdateResponse {
        topic: topic_to_wire(ctx, cfg).await?,
    })
}

async fn topic_delete_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    name: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    run_blocking(move || svc.delete_topic(&bctx, &name).map_err(map_bus_error)).await?;
    Ok(BusPayload::TopicDeleteResponse)
}

/// Config, per-partition figures and per-group lag of one topic, plus the
/// caller's own rights on it. Everything below the config needs read access
/// to the topic; without it the response still carries the config (the
/// topic list shows it anyway) and `access`, so the UI can say why the rest
/// is not shown. Lag comes from `BusService::group_lag`, which never writes
/// the group's `bus_groups` row.
async fn topic_detail_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    name: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let name_for_cfg = name.clone();
    let cfg = run_blocking(move || {
        topics::get_topic(&db, &instance, &org_id, &name_for_cfg)
            .map_err(map_bus_error)?
            .ok_or_else(|| {
                ProtocolError::not_found(format!("bus.topic_not_found: '{name_for_cfg}'"))
            })
    })
    .await?;

    let svc = g.svc.clone();
    let bctx_access = bctx.clone();
    let name_access = name.clone();
    let (can_read, can_write, topic_admin) =
        run_blocking(move || Ok(svc.topic_access(&bctx_access, &name_access))).await?;
    let access = BusTopicAccessWire {
        can_read,
        can_write,
        can_admin: topic_admin && is_org_admin(ctx),
    };
    let admin_labels = topic_admin_labels(ctx, &g, &name).await?;
    let mut topic_wire = topic_to_wire(ctx, cfg.clone()).await?;
    if !can_read {
        // The description and the author say what the topic carries and who
        // runs it - content of the topic, not of the list every reader sees.
        topic_wire.description = String::new();
        topic_wire.created_by = None;
        topic_wire.created_by_label = None;
        return Ok(BusPayload::TopicDetailResponse {
            topic: topic_wire,
            partitions: Vec::new(),
            groups: Vec::new(),
            access: Some(access),
            admin_labels,
        });
    }

    let local_db = g.svc.local_db().clone();
    let org_id2 = g.org_id.clone();
    let name2 = name.clone();
    let partitions_n = cfg.partitions;
    let group_rows = run_blocking(move || {
        repository::bus_group_list(&local_db, &org_id2)
            .map(|rows| {
                rows.into_iter()
                    .filter(|g| g.topic == name2 && !is_hidden_group(&g.group_id))
                    .collect::<Vec<_>>()
            })
            .map_err(|e| db_err("bus_group_list", e))
    })
    .await?;

    let name3 = name.clone();
    let bctx2 = bctx.clone();
    let org_id3 = g.org_id.clone();
    let local_node_id = ctx.state.local_node_id.to_string();
    let svc = g.svc.clone();
    // Follow-up toru P task 3: per-partition figures now come from
    // `BusService::partition_stats` - a no-consumer-session, no-`bus_groups`
    // -row read (unlike the earlier PROBE_GROUP-backed `open_consumer` this
    // replaced), which also supplies `earliest_offset`/`size_bytes`/
    // `segments` for free.
    //
    // M2 (PLAN-M2 §1f), additive: `leader_node_id`/`leader_epoch`/
    // `isr_count`/`replica_count`/`high_watermark` come from ONE
    // `coordinator.snapshot()` call for the whole topic (not one per
    // partition - the coordinator itself decides what a whole-topic
    // snapshot costs) when a `ReplicationCoordinator` is installed; the
    // honest RF=1 fallback otherwise mirrors `replica_list_v1`'s own
    // (this node is the sole replica, `leader_epoch=0`).
    let partitions_wire = run_blocking(
        move || -> Result<Vec<BusPartitionInfoWire>, ProtocolError> {
            let snapshot = svc
                .replication()
                .map(|c| c.snapshot(&org_id3, Some(&name3)));
            (0..partitions_n)
                .map(|partition| {
                    let stats = svc
                        .partition_stats(&bctx2, &name3, partition)
                        .map_err(map_bus_error)?;
                    let (leader_node_id, leader_epoch, isr_count, replica_count, high_watermark) =
                        match snapshot
                            .as_ref()
                            .and_then(|s| s.partitions.iter().find(|p| p.partition == partition))
                        {
                            Some(p) => (
                                p.leader_node_id.clone(),
                                p.leader_epoch,
                                p.isr.len() as u32,
                                p.replicas.len() as u32,
                                p.high_watermark,
                            ),
                            None => (Some(local_node_id.clone()), 0, 1, 1, stats.high_watermark),
                        };
                    // Display-only: a retention sweep racing this read can
                    // move the floor between the two calls, which leaves
                    // the time unknown rather than failing the whole view.
                    let earliest_timestamp_ms = svc
                        .partition_earliest_timestamp(&bctx2, &name3, partition)
                        .unwrap_or(None);
                    Ok(BusPartitionInfoWire {
                        partition,
                        log_end_offset: stats.high_watermark,
                        earliest_offset: stats.earliest_offset,
                        size_bytes: stats.size_bytes,
                        segments: stats.segments,
                        leader_node_id,
                        leader_epoch,
                        isr_count,
                        replica_count,
                        high_watermark,
                        earliest_timestamp_ms,
                    })
                })
                .collect()
        },
    )
    .await?;

    let bctx3 = bctx.clone();
    let name4 = name.clone();
    let svc = g.svc.clone();
    let groups_wire = run_blocking(
        move || -> Result<Vec<BusGroupLagSummaryWire>, ProtocolError> {
            let mut out = Vec::with_capacity(group_rows.len());
            let from_replica = svc.reads_from_replica(&bctx3.org_id, &name4);
            for row in group_rows {
                // A group whose lag this session cannot read here (revoked
                // ACL, a partition led by another node) is left out rather
                // than failing the whole detail view.
                let Ok(parts) = svc.group_lag(&bctx3, &row.group_id, &name4) else {
                    continue;
                };
                let lag_total: u64 = parts.iter().map(|p| p.lag).sum();
                out.push(BusGroupLagSummaryWire {
                    group: row.group_id,
                    lag_total,
                    from_replica,
                });
            }
            Ok(out)
        },
    )
    .await?;

    Ok(BusPayload::TopicDetailResponse {
        topic: topic_wire,
        partitions: partitions_wire,
        groups: groups_wire,
        access: Some(access),
        admin_labels,
    })
}

/// Names of the subjects holding an `admin`/`*` ALLOW row in `topic`'s ACL -
/// what a caller without admin rights is told ("zmiany może robić …").
/// Subjects this node cannot name (deleted user/group) are left out: an id
/// would not tell the reader anything.
async fn topic_admin_labels(
    ctx: &HandlerContext,
    g: &Gate,
    topic: &str,
) -> Result<Vec<String>, ProtocolError> {
    let db = ctx.state.db.clone();
    let resource_id = crate::services::bus_authorizer::topic_acl_resource_id(
        g.instance.as_str(),
        &g.org_id,
        topic,
    );
    let org_id = g.org_id.clone();
    run_blocking(move || {
        let admins: Vec<(String, String)> =
            repository::resource_permissions::list_for_resource(&db, "topic", &resource_id)
                .map_err(|e| db_err("resource_permissions::list_for_resource", e))?
                .into_iter()
                .filter(|r| r.access_level == "allow" && matches!(r.action.as_str(), "admin" | "*"))
                .map(|r| (r.subject_type, r.subject_id))
                .collect();
        let labels = SubjectLabels::resolve(&db, &org_id, &admins, &[])?;
        let mut names: Vec<String> = admins
            .iter()
            .filter_map(|(kind, id)| labels.subject(kind, id).0)
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    })
    .await
}

// =============================================================================
// Consumer groups
// =============================================================================

async fn group_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let svc = g.svc.clone();
    let org_admin = is_org_admin(ctx);
    let db = ctx.state.db.clone();
    let groups = run_blocking(move || {
        let rows = visible_groups(&svc, &bctx, &org_id)?;
        let keys = KeyGroupNames::load(&db)?;
        let mut access = TopicAccessCache::default();
        let mut replica_topics = std::collections::HashMap::new();
        Ok(rows
            .into_iter()
            .map(|g| {
                let (key_name, key_gone) = keys.of(&g.group_id);
                let from_replica = *replica_topics
                    .entry(g.topic.clone())
                    .or_insert_with(|| svc.reads_from_replica(&bctx.org_id, &g.topic));
                BusGroupSummaryWire {
                    from_replica,
                    lag_total: group_lag_total(&svc, &bctx, &g.group_id, &g.topic),
                    can_admin: org_admin && access.get(&svc, &bctx, &g.topic).2,
                    group: g.group_id,
                    topic: g.topic,
                    commit_mode: g.commit_mode,
                    paused: g.paused,
                    created_at_ms: g.created_at_ms,
                    updated_at_ms: g.updated_at_ms,
                    key_name,
                    key_gone,
                }
            })
            .collect())
    })
    .await?;
    Ok(BusPayload::GroupListResponse { groups })
}

/// The names of the API keys behind `k:<key uid>[.<name>]` consumer groups,
/// read once per request: a key's group is listed under its key's name, and
/// the group of a key that no longer exists is marked as such.
struct KeyGroupNames(std::collections::HashMap<String, String>);

impl KeyGroupNames {
    fn load(db: &crate::db::DbPool) -> Result<Self, ProtocolError> {
        Ok(Self(
            repository::list_api_keys(db)
                .map_err(|e| db_err("list_api_keys", e))?
                .into_iter()
                .map(|k| (k.uid, k.name))
                .collect(),
        ))
    }

    /// `(key_name, key_gone)` of a group: the key's name while the key
    /// exists, `key_gone` for a key's group whose key does not; `(None,
    /// false)` for every other group.
    fn of(&self, group: &str) -> (Option<String>, bool) {
        let Some(rest) = group.strip_prefix(bus::API_KEY_GROUP_PREFIX) else {
            return (None, false);
        };
        let uid = rest.split_once('.').map_or(rest, |(uid, _)| uid);
        match self.0.get(uid) {
            Some(name) => (Some(name.clone()), false),
            None => (None, true),
        }
    }
}

fn is_org_admin(ctx: &HandlerContext) -> bool {
    ctx.org_context.as_ref().is_some_and(|o| o.has("org.admin"))
}

/// The one check behind everything that changes who is restricted from what
/// on a topic (its data-hiding rules, the schema derived from them, its access
/// entries, and an API key's topic right) and behind listing the rules: the
/// caller must administer THAT topic - a topic ACL deny on `admin` counts -
/// and hold the organisation Admin role. The instance `bus.admin` tier alone
/// is not enough; it is what an operator delegated by the matrix holds without
/// being an administrator of every topic. Reading the access list itself
/// (`acl_list_v1`) stays at `gate_read`.
async fn require_topic_admin(
    ctx: &HandlerContext,
    g: &Gate,
    topic: &str,
) -> Result<(), ProtocolError> {
    let bctx = bus_ctx(g);
    let svc = g.svc.clone();
    let topic_for_access = topic.to_string();
    let (_, _, topic_admin) =
        run_blocking(move || Ok(svc.topic_access(&bctx, &topic_for_access))).await?;
    topic_admin_verdict(ctx, topic_admin, topic)
}

/// `require_topic_admin` for the synchronous API key handlers, which cannot
/// await; the same answer, asked of the same engine.
fn require_topic_admin_blocking(
    ctx: &HandlerContext,
    g: &Gate,
    topic: &str,
) -> Result<(), ProtocolError> {
    let (_, _, topic_admin) = g.svc.topic_access(&bus_ctx(g), topic);
    topic_admin_verdict(ctx, topic_admin, topic)
}

fn topic_admin_verdict(
    ctx: &HandlerContext,
    topic_admin: bool,
    topic: &str,
) -> Result<(), ProtocolError> {
    if topic_admin && is_org_admin(ctx) {
        Ok(())
    } else {
        Err(map_bus_error(BusServiceError::PermissionDenied {
            action: bus::BusAction::Admin.as_str(),
            topic: topic.to_string(),
        }))
    }
}

/// `BusService::topic_access` per distinct topic: a group list touches the
/// same topic once per group reading it, and each answer costs three
/// authorizer calls.
#[derive(Default)]
struct TopicAccessCache(std::collections::HashMap<String, (bool, bool, bool)>);

impl TopicAccessCache {
    fn get(
        &mut self,
        svc: &bus::BusService,
        bctx: &BusCallContext,
        topic: &str,
    ) -> (bool, bool, bool) {
        if let Some(access) = self.0.get(topic) {
            return *access;
        }
        let access = svc.topic_access(bctx, topic);
        self.0.insert(topic.to_string(), access);
        access
    }
}

/// The org's consumer groups this caller may see: hidden `tf-*` groups are
/// dropped, and so is every group of a topic the caller may not Consume -
/// a group's name, commit mode and paused state describe that topic's
/// readers and must not reach someone who cannot read the topic itself.
fn visible_groups(
    svc: &bus::BusService,
    bctx: &BusCallContext,
    org_id: &str,
) -> Result<Vec<repository::DbBusGroup>, ProtocolError> {
    let mut access = TopicAccessCache::default();
    Ok(repository::bus_group_list(svc.local_db(), org_id)
        .map_err(|e| db_err("bus_group_list", e))?
        .into_iter()
        .filter(|g| !is_hidden_group(&g.group_id) && access.get(svc, bctx, &g.topic).0)
        .collect())
}

/// A group's lag summed over the topic's partitions, or `None` when this
/// session cannot measure it on this node (see `BusGroupSummaryWire::
/// lag_total`'s doc) - never a guessed `0`.
fn group_lag_total(
    svc: &bus::BusService,
    bctx: &BusCallContext,
    group: &str,
    topic: &str,
) -> Option<u64> {
    svc.group_lag(bctx, group, topic)
        .ok()
        .map(|parts| parts.iter().map(|p| p.lag).sum())
}

async fn group_detail_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    group: String,
    topic: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let svc = g.svc.clone();
    let (group_clone, topic_clone) = (group.clone(), topic.clone());
    let bctx_access = bctx.clone();
    let row = run_blocking(move || {
        // Authorized before the lookup, with the same answer for both: a
        // distinct "denied" would tell a caller who cannot read the topic
        // which groups exist on it.
        let readable = svc.topic_access(&bctx_access, &topic_clone).0;
        let row = if readable {
            repository::bus_group_get(svc.local_db(), &org_id, &group_clone, &topic_clone)
                .map_err(|e| db_err("bus_group_get", e))?
        } else {
            None
        };
        row.ok_or_else(|| {
            ProtocolError::not_found(format!(
                "bus.group_not_found: '{group_clone}' on '{topic_clone}'"
            ))
        })
    })
    .await?;

    // `group_lag` reads the committed offsets without a consumer session:
    // opening one here would rewrite this group's `commit_mode` in
    // `bus_groups` on every poll (the value its own program chose).
    let group2 = group.clone();
    let topic2 = topic.clone();
    let svc = g.svc.clone();
    let (partitions, from_replica) = run_blocking(move || {
        let partitions = svc
            .group_lag(&bctx, &group2, &topic2)
            .map_err(map_bus_error)?
            .into_iter()
            .map(|p| BusGroupPartitionDetailWire {
                partition: p.partition,
                committed_offset: p.committed_offset,
                lag: p.lag,
            })
            .collect();
        Ok((partitions, svc.reads_from_replica(&bctx.org_id, &topic2)))
    })
    .await?;

    let db = ctx.state.db.clone();
    let keys = run_blocking(move || KeyGroupNames::load(&db)).await?;
    let (key_name, key_gone) = keys.of(&row.group_id);
    Ok(BusPayload::GroupDetailResponse {
        detail: BusGroupDetailWire {
            group: row.group_id,
            topic: row.topic,
            commit_mode: row.commit_mode,
            paused: row.paused,
            partitions,
            key_name,
            key_gone,
            from_replica,
        },
    })
}

async fn group_pause_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    group: String,
    topic: String,
) -> Result<BusPayload, ProtocolError> {
    // Admin tier, like the offset move and the UI's `can_admin`: pausing
    // stops every consumer of the group, whoever runs it.
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    run_blocking(move || {
        svc.pause_group(&bctx, &group, &topic)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::GroupPauseResponse)
}

async fn group_resume_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    group: String,
    topic: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    run_blocking(move || {
        svc.resume_group(&bctx, &group, &topic)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::GroupResumeResponse)
}

async fn offset_reset_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    group: String,
    topic: String,
    partition: u32,
    mode: BusOffsetResetMode,
) -> Result<BusPayload, ProtocolError> {
    // §4.3: rewrites committed consumer state - admin tier.
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let new_offset = match mode {
        BusOffsetResetMode::Explicit { offset } => {
            run_blocking(move || {
                svc.reset_offset(&bctx, &group, &topic, partition, offset)
                    .map_err(map_bus_error)?;
                Ok(offset)
            })
            .await?
        }
        // Follow-up toru P/M1-R2 decision 1 (review N-1): goes through the
        // exact same admin path (`svc.reset_offset`, `force_commit`,
        // `bus.offset.reset` audit) as `Explicit`/`Latest`/`Timestamp`
        // below, unlike the OLD implementation's `open_consumer` +
        // `seek_to_earliest` - which internally calls `GroupOffsetStore::
        // commit` (the CONSUMER path, whose monotonicity guard rejects any
        // move backward with `OffsetRegression`). That made "Najwcześniejszy"
        // the one reset mode that could never actually move a commit
        // backward for a group that had committed anything at all - exactly
        // backward, the single most common reason an operator resets a
        // group in the first place ("replay the whole backlog").
        BusOffsetResetMode::Earliest => {
            run_blocking(move || -> Result<u64, ProtocolError> {
                let earliest = svc
                    .partition_stats(&bctx, &topic, partition)
                    .map_err(map_bus_error)?
                    .earliest_offset;
                svc.reset_offset(&bctx, &group, &topic, partition, earliest)
                    .map_err(map_bus_error)?;
                Ok(earliest)
            })
            .await?
        }
        // Follow-up toru P/M1-R2 decision 3: `partition_stats` (a
        // no-consumer-session read) replaces the old `PROBE_GROUP`-backed
        // `open_consumer`/`lag()` probe for "what is the high watermark" -
        // see this file's module doc.
        BusOffsetResetMode::Latest => {
            run_blocking(move || -> Result<u64, ProtocolError> {
                let latest = svc
                    .partition_stats(&bctx, &topic, partition)
                    .map_err(map_bus_error)?
                    .high_watermark;
                svc.reset_offset(&bctx, &group, &topic, partition, latest)
                    .map_err(map_bus_error)?;
                Ok(latest)
            })
            .await?
        }
        // Follow-up toru P task 4: PLAN M04's 4th reset mode, resolved via
        // `BusService::resolve_offset_for_timestamp` (wraps the engine's
        // `PartitionReader::fetch_from_timestamp`) rather than requiring a
        // real consumer session - this is a read-only lookup, not a commit,
        // so it needs no `open_consumer`/`bus_groups` row of its own.
        BusOffsetResetMode::Timestamp { ts_ms } => {
            run_blocking(move || -> Result<u64, ProtocolError> {
                let resolved = svc
                    .resolve_offset_for_timestamp(&bctx, &topic, partition, ts_ms)
                    .map_err(map_bus_error)?;
                svc.reset_offset(&bctx, &group, &topic, partition, resolved)
                    .map_err(map_bus_error)?;
                Ok(resolved)
            })
            .await?
        }
    };
    Ok(BusPayload::OffsetResetResponse { new_offset })
}

/// Read-only preview for the "from a chosen time" reset: which offset
/// `OffsetReset { Timestamp }` would move to, without moving anything.
/// `bus.read`; `resolve_offset_for_timestamp` itself demands Consume on the
/// topic and checks the partition range.
async fn offset_for_timestamp_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    partition: u32,
    ts_ms: i64,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let offset = run_blocking(move || {
        svc.resolve_offset_for_timestamp(&bctx, &topic, partition, ts_ms)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::OffsetForTimestampResponse { offset })
}

// =============================================================================
// Message preview (audited `bus.messages.browse`) and DLQ
// =============================================================================

#[allow(clippy::too_many_arguments)]
async fn messages_browse_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    from_offset: Option<u64>,
    from_offsets: Vec<BusPartitionOffsetWire>,
    limit: u32,
    partition: Option<u32>,
    correlation_id: Option<String>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    if let Some(id) = correlation_id.as_deref() {
        if !bus::correlation::validate(id) {
            return Err(ProtocolError::bad_request(
                "bus.invalid_argument: correlation_id must be 1-128 ASCII characters \
                 [A-Za-z0-9._:-] starting with a letter or digit",
            ));
        }
    }
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let topic_for_cfg = topic.clone();
    let partitions = run_blocking(move || {
        topics::get_topic(&db, &instance, &org_id, &topic_for_cfg)
            .map_err(map_bus_error)?
            .map(|c| c.partitions)
            .ok_or_else(|| {
                ProtocolError::not_found(format!("bus.topic_not_found: '{topic_for_cfg}'"))
            })
    })
    .await?;
    validate_partition_filter(partition, partitions, &topic)?;

    let starts = resolve_partition_starts(from_offset, &from_offsets, partitions);
    let topic_for_fetch = topic.clone();
    // `BusService::peek` audits `bus.messages.browse` itself (once per
    // partition it actually reads AND returns >= 1 record - P3-5 follow-up,
    // `KRYTYK-M1-R3.md`) - this handler no longer writes its own row, which
    // used to duplicate that audit under the OLD throwaway-consumer
    // implementation (follow-up toru P task 1).
    let (records, has_more, next_offset, partitions_wire) = run_blocking(move || {
        peek_topic(
            &bctx,
            &topic_for_fetch,
            partitions,
            &starts,
            limit,
            partition,
            correlation_id.as_deref(),
        )
    })
    .await?;

    let records = records.iter().map(record_to_preview).collect();
    Ok(BusPayload::MessagesBrowseResponse {
        result: BusMessagesBrowseResultWire {
            records,
            has_more,
            next_offset,
            partitions: partitions_wire,
        },
    })
}

#[allow(clippy::too_many_arguments)]
async fn dlq_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    source_topic: String,
    from_offset: Option<u64>,
    from_offsets: Vec<BusPartitionOffsetWire>,
    limit: u32,
    partition: Option<u32>,
    newest_first: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    // The scalar applies one bound to every partition, which backwards
    // paging cannot honour: each partition's next page ends at its OWN
    // `next_offset`, so one shared value would skip records.
    if newest_first && from_offset.is_some() {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: newest_first pages with from_offsets (one bound per \
             partition); the scalar from_offset is not accepted with it",
        ));
    }
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let dlq_topic = dlq::dlq_topic_name(&source_topic);
    let dlq_topic_for_cfg = dlq_topic.clone();
    let partitions = run_blocking(move || {
        topics::get_topic(&db, &instance, &org_id, &dlq_topic_for_cfg)
            .map_err(map_bus_error)?
            .map(|c| c.partitions)
            .ok_or_else(|| {
                ProtocolError::not_found(format!(
                    "bus.topic_not_found: '{dlq_topic_for_cfg}' (DLQ never used yet)"
                ))
            })
    })
    .await?;
    validate_partition_filter(partition, partitions, &dlq_topic)?;

    let starts = resolve_partition_starts(from_offset, &from_offsets, partitions);
    let dlq_topic_for_fetch = dlq_topic.clone();
    let dlq_topic_for_filter = dlq_topic.clone();
    let (records, has_more, next_offset, partitions_wire) = run_blocking(move || {
        let (records, has_more, next_offset, partitions_wire) = if newest_first {
            peek_dlq_newest_first(
                &bctx,
                &dlq_topic_for_fetch,
                partitions,
                &starts,
                limit,
                partition,
            )?
        } else {
            peek_topic(
                &bctx,
                &dlq_topic_for_fetch,
                partitions,
                &starts,
                limit,
                partition,
                None,
            )?
        };
        // M1-R2 review N-5, coordinator decision 2: `peek` itself stays
        // discard-unaware (it also backs `MessagesBrowse`, which never
        // reads a DLQ topic) - filtering a discarded record out of what
        // `DlqList` shows happens here, at this dispatch-layer wrapper.
        let records = filter_out_discarded(&bctx, &dlq_topic_for_filter, records)?;
        Ok((records, has_more, next_offset, partitions_wire))
    })
    .await?;
    let records = records.iter().map(record_to_dlq_wire).collect();
    Ok(BusPayload::DlqListResponse {
        result: BusDlqListResultWire {
            records,
            has_more,
            next_offset,
            partitions: partitions_wire,
        },
    })
}

async fn dlq_retry_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    source_topic: String,
    partition: u32,
    offset: u64,
) -> Result<BusPayload, ProtocolError> {
    // §4.3: republishes an existing record - write tier.
    let g = gate_write(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let dlq_topic = dlq::dlq_topic_name(&source_topic);
    let result = run_blocking(move || {
        svc.dlq_retry(&bctx, &dlq_topic, partition, offset)
            .map_err(map_bus_error)
    })
    .await?;
    // 1 when the message is back in its topic - also when an earlier,
    // interrupted retry had already put it there - and 0 when the topic's
    // validation sent it back to the unprocessed ones.
    Ok(BusPayload::DlqRetryResponse {
        accepted: u32::from(bus::dlq_republished(&result)),
    })
}

async fn dlq_discard_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    source_topic: String,
    partition: u32,
    offset: u64,
) -> Result<BusPayload, ProtocolError> {
    // §4.3: destroys the only remaining copy of a failed record - admin tier.
    let g = gate_admin(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let dlq_topic = dlq::dlq_topic_name(&source_topic);
    run_blocking(move || {
        svc.dlq_discard(&bctx, &dlq_topic, partition, offset)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::DlqDiscardResponse)
}

async fn dlq_retry_all_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    source_topic: String,
    max_records: u32,
) -> Result<BusPayload, ProtocolError> {
    // §4.3: bounded (DLQ_RETRY_ALL_MAX), same tier as the single retry.
    let g = gate_write(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let dlq_topic = dlq::dlq_topic_name(&source_topic);
    let max_records = max_records.clamp(1, DLQ_RETRY_ALL_MAX) as usize;

    // Every single retry below needs administration of the topic; asked
    // once here, so a caller without it is refused instead of answered
    // "0 retried, N failed".
    let (_, _, topic_admin) = g.svc.topic_access(&bctx, &dlq_topic);
    if !topic_admin {
        return Err(map_bus_error(BusServiceError::PermissionDenied {
            action: bus::BusAction::Admin.as_str(),
            topic: dlq_topic,
        }));
    }

    let dlq_topic_for_cfg = dlq_topic.clone();
    let partitions = run_blocking(move || {
        topics::get_topic(&db, &instance, &org_id, &dlq_topic_for_cfg)
            .map_err(map_bus_error)?
            .map(|c| c.partitions)
            .ok_or_else(|| {
                ProtocolError::not_found(format!(
                    "bus.topic_not_found: '{dlq_topic_for_cfg}' (DLQ never used yet)"
                ))
            })
    })
    .await?;

    let bctx2 = bctx.clone();
    let dlq_topic2 = dlq_topic.clone();
    let (records, skipped_rejected) = run_blocking(move || {
        retryable_dlq_records(
            &bctx2,
            &dlq_topic2,
            partitions,
            max_records,
            DLQ_RETRY_ALL_SCAN_MAX,
        )
    })
    .await?;

    let (mut retried, mut failed) = (0u32, 0u32);
    for (partition, offset) in records {
        let bctx3 = bctx.clone();
        let dlq_topic3 = dlq_topic.clone();
        let svc = g.svc.clone();
        let outcome =
            run_blocking(move || Ok(svc.dlq_retry(&bctx3, &dlq_topic3, partition, offset))).await?;
        match outcome {
            Ok(result) if bus::dlq_republished(&result) => retried += 1,
            // The topic's validation rejected it again: it went back to the
            // unprocessed messages as a new record, it was not retried.
            Ok(_) => failed += 1,
            // Retried or discarded by someone else since it was read: not
            // this call's failure, and never republished twice.
            Err(BusServiceError::DlqRecordHandled { .. }) => {}
            Err(_) => failed += 1,
        }
    }
    Ok(BusPayload::DlqRetryAllResponse {
        retried,
        failed,
        skipped_rejected,
    })
}

/// The oldest `max_records` records of `dlq_topic` "Ponów wszystkie" acts
/// on, oldest arrival (`dlq::arrival_ms`) first across all partitions:
/// waiting ones only (a retried or discarded record is never republished
/// again - M1-R2 review N-5), and never one rejected at write time
/// (`dlq::rejected_at_write`), which the topic's validation would only send
/// back as a new record. At most `scan_cap` waiting records are read in
/// total, each partition getting an even share of what is left of it when
/// its turn comes (what one partition does not use goes to the next) -
/// located from the handled set alone and read as ranges of waiting offsets
/// (`BusService::peek_runs`, keeping no payload), so handled records are
/// never read and one call reads a bounded number of records whatever sits
/// at the heads. Each partition contributes its oldest `max_records` such
/// records within its share; the union is ordered by arrival and cut at
/// `max_records`. Only coordinates come back, with the number of records
/// rejected at write that were read and left: `dlq_retry` reads the record
/// itself.
fn retryable_dlq_records(
    bctx: &BusCallContext,
    dlq_topic: &str,
    partitions: u32,
    max_records: usize,
    scan_cap: usize,
) -> Result<(Vec<(u32, u64)>, u32), ProtocolError> {
    let svc = instance_service(&bctx.instance_id)?;
    let mut picked: Vec<(i64, u32, u64)> = Vec::new();
    let mut budget = scan_cap;
    let mut skipped_rejected = 0u32;
    for partition in 0..partitions {
        // The reads below are served by any replica; retrying what they find
        // is the leader's alone, so a replica refuses here, naming the
        // leader, instead of reporting every record as a failed retry.
        svc.require_partition_leader(bctx, dlq_topic, partition)
            .map_err(map_bus_error)?;
        let share = budget.div_ceil((partitions - partition) as usize);
        let stats = svc
            .partition_stats(bctx, dlq_topic, partition)
            .map_err(map_bus_error)?;
        let handled: std::collections::BTreeSet<u64> = svc
            .dlq_discarded_offsets(bctx, dlq_topic, partition)
            .map_err(map_bus_error)?
            .into_iter()
            .collect();
        let mut cursor = stats.earliest_offset;
        let (mut found, mut scanned) = (0usize, 0usize);
        while found < max_records && scanned < share {
            let runs = waiting_runs(
                cursor,
                stats.high_watermark,
                &handled,
                (max_records - found).min(share - scanned),
                RunsFrom::Oldest,
            );
            let Some(read_to) = runs.last().map(|r| r.end) else {
                break;
            };
            scanned += runs
                .iter()
                .map(|r| (r.end - r.start) as usize)
                .sum::<usize>();
            let peeked = svc
                .peek_runs(bctx, dlq_topic, partition, &runs, 0)
                .map_err(map_bus_error)?;
            for record in peeked.records {
                if dlq::rejected_at_write(&record.headers) {
                    skipped_rejected += 1;
                } else {
                    found += 1;
                    picked.push((
                        dlq::arrival_ms(&record.headers, record.timestamp_ms),
                        record.partition,
                        record.offset,
                    ));
                }
            }
            cursor = read_to;
        }
        budget -= scanned;
    }
    picked.sort_unstable();
    picked.truncate(max_records);
    Ok((
        picked
            .into_iter()
            .map(|(_, partition, offset)| (partition, offset))
            .collect(),
        skipped_rejected,
    ))
}

// =============================================================================
// ACL (thin wrapper over `resource_permissions`, resource_type = "topic" -
// see `services::bus_authorizer`'s doc for what this does NOT model)
// =============================================================================

async fn acl_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
) -> Result<BusPayload, ProtocolError> {
    // §4.3: reading who may touch a topic is not itself privileged.
    let g = gate_read(ctx, instance_id)?;
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let org_id = g.org_id.clone();
    let entries = run_blocking(move || {
        let resource_id =
            crate::services::bus_authorizer::topic_acl_resource_id(&instance, &org_id, &topic);
        let rows = repository::resource_permissions::list_for_resource(&db, "topic", &resource_id)
            .map_err(|e| db_err("resource_permissions::list_for_resource", e))?;
        let subjects: Vec<(String, String)> = rows
            .iter()
            .map(|r| (r.subject_type.clone(), r.subject_id.clone()))
            .collect();
        let labels = SubjectLabels::resolve(&db, &org_id, &subjects, &[])?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let (subject_label, member_count) = labels.subject(&r.subject_type, &r.subject_id);
                BusAclEntryWire {
                    subject_type: r.subject_type,
                    subject_id: r.subject_id,
                    access_level: r.access_level,
                    action: r.action,
                    subject_label,
                    member_count,
                }
            })
            .collect())
    })
    .await?;
    Ok(BusPayload::AclListResponse { entries })
}

async fn acl_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    subject_type: String,
    subject_id: String,
    access_level: String,
    action: String,
) -> Result<BusPayload, ProtocolError> {
    // §4.3: authorization surface - admin tier.
    let g = gate_admin(ctx, instance_id)?;
    // Every access change - granting, denying and clearing alike - is
    // administration of THIS topic, so a topic administrator's deny holds
    // against an operator holding only the instance tier, and against that
    // operator clearing it. The one exception is a site administrator, who
    // may always clear: it is the way back into a topic whose every
    // administrator ended up denied.
    if access_level != "clear" || !SessionAuthKind::Admin.session_satisfies(&ctx.session) {
        require_topic_admin(ctx, &g, &topic).await?;
    }
    // plan-app-platform §7 W4 finding 8: validation only guards the SET
    // path. A `clear` request must always be able to remove an ACL row,
    // even one keyed by a topic name that a LATER rule change made invalid
    // or reserved (e.g. a name that would fail `validate_user_topic_name`
    // today but did not when the row was created) - otherwise such a row
    // can never be removed through this API at all.
    if access_level != "clear" {
        crate::bus::topics::validate_user_topic_name(&topic).map_err(map_bus_error)?;
    }
    // migration 168: `action` is independently keyed, so `clear` removes
    // only the row for THIS action - clearing a `write` deny must never
    // also drop a subject's separately-granted `read`/`admin` rows.
    if !matches!(action.as_str(), "read" | "write" | "admin" | "*") {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: action must be 'read', 'write', 'admin' or '*'",
        ));
    }
    // An addon is its own kind of subject (migration 177), never a user row
    // carrying the addon's id - see `bus_authorizer::topic_acl_allows`.
    if !matches!(
        subject_type.as_str(),
        "user" | "group" | "api_key" | "addon"
    ) {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: subject_type must be 'user', 'group', 'api_key' or 'addon'",
        ));
    }
    // Removing a row accepts any stored id - one replicated from a peer or
    // written before ids were checked must always be removable; only a
    // write is held to the id charset.
    if access_level == "clear" {
        require_non_empty_subject_id(&subject_id)?;
    } else {
        require_valid_subject_id(&subject_id)?;
    }
    // An API key reads or writes a topic's messages and nothing else
    // (package K, `bus_authorizer`'s `API KEY SUBJECTS` doc): its `admin`
    // rows would never be honoured and a `'*'` allow would grant read and
    // write in one row, so neither is written. Only a general key acts as
    // itself on the bus; a row for any other key would never be consulted.
    // The rights of a bridge's key follow the routes of its bridge and are
    // changed there only - a clear included: the next edit would put it back.
    if subject_type == "api_key" {
        let (ctx2, key) = (ctx.clone(), subject_id.clone());
        run_blocking(move || {
            crate::dispatch::handlers::refuse_bridge_key_rights(&ctx2, &key, "acl_set")
        })
        .await?;
    }
    if access_level != "clear" && subject_type == "api_key" {
        if !matches!(action.as_str(), "read" | "write") {
            return Err(ProtocolError::bad_request(
                "bus.invalid_argument: an API key's topic right is 'read' or 'write'",
            ));
        }
        let db = ctx.state.db.clone();
        let id = subject_id.clone();
        let is_general_key = run_blocking(move || {
            repository::get_api_key_by_uid(&db, &id)
                .map(|key| key.is_some_and(|k| k.key_type == "general"))
                .map_err(|e| db_err("get_api_key_by_uid", e))
        })
        .await?;
        if !is_general_key {
            return Err(ProtocolError::not_found(
                "bus.subject_not_found: no general API key with this id",
            ));
        }
    }
    // A `'user'` row naming an addon admits nothing and only denies through
    // the fail-closed fallback - never what an administrator granting access
    // meant. Clearing one stays possible: that is how a pre-177 stand-in row
    // is removed.
    if access_level != "clear" && subject_type == "user" {
        let db = ctx.state.db.clone();
        let id = subject_id.clone();
        let names_addon = run_blocking(move || {
            repository::names_an_addon_not_a_user(&db, &id)
                .map_err(|e| db_err("names_an_addon_not_a_user", e))
        })
        .await?;
        if names_addon {
            return Err(ProtocolError::bad_request(format!(
                "bus.subject_is_addon: '{subject_id}' is an addon, not a user - use subject_type 'addon'"
            )));
        }
    }
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let (org_id, topic2, subject_type2, subject_id2, access_level2, action2) = (
        g.org_id.clone(),
        topic.clone(),
        subject_type.clone(),
        subject_id.clone(),
        access_level.clone(),
        action.clone(),
    );
    run_blocking(move || {
        let resource_id =
            crate::services::bus_authorizer::topic_acl_resource_id(&instance, &org_id, &topic2);
        if access_level2 == "clear" {
            repository::resource_permissions::clear_with_action(
                &db,
                "topic",
                &resource_id,
                &subject_type2,
                &subject_id2,
                &action2,
            )
            .map_err(|e| db_err("resource_permissions::clear_with_action", e))
        } else {
            if !matches!(access_level2.as_str(), "allow" | "deny") {
                return Err(ProtocolError::bad_request(
                    "bus.invalid_argument: access_level must be 'allow', 'deny' or 'clear'",
                ));
            }
            // An entry belongs to a topic that exists, like a data-hiding rule
            // (`field_policies::set_policy`); see `set_topic_rule`.
            let written = repository::resource_permissions::set_topic_rule(
                &db,
                &resource_id,
                &subject_type2,
                &subject_id2,
                &action2,
                &access_level2,
            )
            .map_err(|e| db_err("resource_permissions::set_topic_rule", e))?;
            if written {
                Ok(())
            } else {
                Err(map_bus_error(BusServiceError::TopicNotFound {
                    name: topic2,
                }))
            }
        }
    })
    .await?;
    // Any consumer holding a `ConsumerHandle` re-checks its permission
    // generation on the very next `fetch`/`commit` (PLAN §8.1); this is
    // what makes that generation counter actually move for an ACL edit -
    // see `services::bus_authorizer::bump_acl_generation`'s doc.
    crate::services::bus_authorizer::bump_acl_generation();
    audit_acl_set(
        ctx,
        &g.user_id,
        &topic,
        &subject_type,
        &subject_id,
        &action,
        &access_level,
    );
    Ok(BusPayload::AclSetResponse)
}

/// The `bus.acl.set` audit row of one topic access change, whichever handler
/// made it (`acl_set_v1`, or an API key's topic right set from the key's
/// side, `require_key_topic_rights_admin`).
pub(crate) fn audit_acl_set(
    ctx: &HandlerContext,
    user_id: &str,
    topic: &str,
    subject_type: &str,
    subject_id: &str,
    action: &str,
    access_level: &str,
) {
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(user_id),
        None,
        "bus.acl.set",
        Some(topic),
        Some(&format!(
            "subject_type={subject_type:?} subject_id={subject_id:?} action={action} access_level={access_level}"
        )),
        None,
        Some(&ctx.state.local_node_id),
    );
}

/// Package K: an API key's right to a topic's messages is a topic access
/// entry, however it is written. The API key handlers (`ApiKeyCreateRequest`
/// scopes, `ApiKeyScopeSetRequest`/`ClearRequest`) are site-admin only, but
/// that alone would let a site administrator open a topic of an organisation
/// they do not administer; so they also pass the gates `AclSetRequest` does -
/// `bus.admin` on the instance plus the organisation's admin role for the
/// organisation the entry names, and administration of that topic (a topic
/// deny on `admin` holds here too). Returns the caller's user id and the
/// topic, for the `bus.acl.set` audit row.
pub(crate) fn require_key_topic_rights_admin(
    ctx: &HandlerContext,
    resource_id: &str,
) -> Result<(String, String), ProtocolError> {
    let segments = crate::sync::resource_id::decode_segments(resource_id).unwrap_or_default();
    let [instance_id, org_id, topic] = segments.as_slice() else {
        return Err(ProtocolError::bad_request(
            "topic resource_id must name exactly an instance, an organisation and a topic",
        ));
    };
    let g = gate_admin(ctx, instance_id)?;
    if g.org_id != *org_id {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "bus.org_mismatch: a topic right is granted from within its own organisation",
        ));
    }
    require_topic_admin_blocking(ctx, &g, topic)?;
    Ok((g.user_id, topic.to_string()))
}

/// The revocation side of `require_key_topic_rights_admin`: taking a right
/// away must always be possible, so nothing that only matters for USING a
/// topic is asked - not whether the instance is enabled, nor whether its
/// engine runs on this node. While the instance is installed and the
/// organisation exists, the caller still needs `bus.admin` on the instance
/// and the admin role of that organisation; once either is gone there is no
/// topic administrator left to ask, and the site administrator the key
/// handlers already require may clear the leftover right alone. The id is
/// checked for shape only - clearing never writes, so a name a later rule
/// made invalid stays removable. Returns the caller's user id and the topic.
pub(crate) fn require_key_topic_rights_clear(
    ctx: &HandlerContext,
    resource_id: &str,
    site_admin_user_id: &str,
) -> Result<(String, String), ProtocolError> {
    let segments = crate::sync::resource_id::decode_segments(resource_id).unwrap_or_default();
    let [instance_id, org_id, topic] = segments.as_slice() else {
        return Err(ProtocolError::bad_request(
            "topic resource_id must name exactly an instance, an organisation and a topic",
        ));
    };
    let db = &ctx.state.db;
    let instance = repository::get_instance_of_package(db, BusInstanceId::PACKAGE_ID, instance_id)
        .map_err(|e| db_err("get_instance_of_package", e))?;
    let org_alive = crate::services::org::get_organization(db, org_id)
        .map_err(|e| db_err("get_organization", e.into()))?
        .is_some_and(|org| org.status != "deleted");
    let Some((resolved_instance, _enabled)) = instance.filter(|_| org_alive) else {
        return Ok((site_admin_user_id.to_string(), topic.to_string()));
    };
    let org = require_org(ctx)?;
    if org.org_id != *org_id || !org.has("org.admin") {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "bus.org_mismatch: a topic right is revoked by an admin of its own organisation",
        ));
    }
    let checker = ctx
        .state
        .permission_checker
        .as_ref()
        .ok_or_else(|| ProtocolError::internal("permission checker unavailable"))?;
    if !checker
        .check(&resolved_instance, &org.user_id, PERM_ADMIN, None)
        .is_granted()
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("{PERM_ADMIN} permission required"),
        ));
    }
    Ok((org.user_id.clone(), topic.to_string()))
}

// =============================================================================
// Field policies (SUM/tentabus/POLITYKI-POL.md, F0 follow-up
// SUM/tentabus/POLITYKI-POL-FORMATY.md - per-field access control, distinct
// from the coarse per-topic ACL above). List, Set and Delete are the admin
// tier (authorization surface - a field policy gates exactly what PII a
// subject can see or write, and listing it names who is restricted from what).
// List is narrower than `gate_read` + instance admin: the caller must be an
// administrator of THAT topic, the same check that gives the dashboard its
// `can_admin`. A reader sees the topic only through their own hiding.
// =============================================================================

async fn field_policy_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    require_topic_admin(ctx, &g, &topic).await?;
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let policies = run_blocking(move || {
        let rows = field_policies::list_policies(&db, &instance, &org_id, &topic)
            .map_err(map_bus_error)?;
        let subjects: Vec<(String, String)> = rows
            .iter()
            .map(|r| (r.subject_type.clone(), r.subject_id.clone()))
            .collect();
        let labels = SubjectLabels::resolve(&db, &org_id, &subjects, &[])?;
        rows.into_iter()
            .map(|row| {
                let subject_type = row.subject_type.clone();
                let subject_id = row.subject_id.clone();
                let direction = row.direction.clone();
                let created_at_ms = row.created_at_ms;
                let updated_at_ms = row.updated_at_ms;
                let row_topic = row.topic.clone();
                let (subject_label, member_count) = labels.subject(&subject_type, &subject_id);
                field_policies::decode(row, &row_topic)
                    .map(|p| BusFieldPolicyWire {
                        subject_type,
                        subject_id,
                        direction,
                        fields: p.fields.into_iter().collect(),
                        required_fields: p.required_fields.into_iter().collect(),
                        created_at_ms,
                        updated_at_ms,
                        masked_fields: p.masked_fields.into_iter().collect(),
                        hashed_fields: p.hashed_fields.into_iter().collect(),
                        subject_label,
                        member_count,
                    })
                    .map_err(map_bus_error)
            })
            .collect::<Result<Vec<_>, _>>()
    })
    .await?;
    Ok(BusPayload::FieldPolicyListResponse { policies })
}

#[allow(clippy::too_many_arguments)]
async fn field_policy_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    subject_type: String,
    subject_id: String,
    direction: String,
    fields: Vec<String>,
    required_fields: Vec<String>,
    masked_fields: Option<Vec<String>>,
    hashed_fields: Option<Vec<String>>,
    expected_updated_at_ms: Option<i64>,
    expect_absent: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    require_topic_admin(ctx, &g, &topic).await?;
    require_valid_subject_id(&subject_id)?;
    let dir = field_policies::Direction::parse(&direction).ok_or_else(|| {
        ProtocolError::bad_request("bus.invalid_argument: direction must be 'write' or 'read'")
    })?;
    let expect = match (expected_updated_at_ms, expect_absent) {
        (None, false) => field_policies::BusFieldPolicyExpect::Any,
        (None, true) => field_policies::BusFieldPolicyExpect::Absent,
        (Some(ts), false) => field_policies::BusFieldPolicyExpect::UpdatedAt(ts),
        (Some(_), true) => {
            return Err(ProtocolError::bad_request(
                "bus.invalid_argument: a rule cannot be both expected absent and expected \
                 changed at a time",
            ))
        }
    };
    let org_id = g.org_id.clone();
    let actor = g.user_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let (topic2, subject_type2, subject_id2) =
        (topic.clone(), subject_type.clone(), subject_id.clone());
    let fields_set: std::collections::BTreeSet<String> = fields.into_iter().collect();
    let required_set: std::collections::BTreeSet<String> = required_fields.into_iter().collect();
    // `None`: a client from before masking - the stored rule's marks stay
    // (`field_policies::set_policy_marks`).
    let masked_set: Option<std::collections::BTreeSet<String>> =
        masked_fields.map(|v| v.into_iter().collect());
    let hashed_set: Option<std::collections::BTreeSet<String>> =
        hashed_fields.map(|v| v.into_iter().collect());
    let mask_count = |set: &Option<std::collections::BTreeSet<String>>| {
        set.as_ref()
            .map_or_else(|| "kept".to_string(), |set| set.len().to_string())
    };
    let (masks, hashed_count) = (mask_count(&masked_set), mask_count(&hashed_set));
    let svc = g.svc.clone();
    let key_org = g.org_id.clone();
    let node_id = ctx.state.local_node_id.to_string();
    let adds_hash = run_blocking(move || {
        // Every check of the rule comes first and writes nothing: a request
        // that is refused makes no key.
        let prepared = field_policies::prepare_policy(
            &db,
            &instance,
            &org_id,
            &topic2,
            &subject_type2,
            &subject_id2,
            dir,
            &fields_set,
            &required_set,
            masked_set.as_ref(),
            hashed_set.as_ref(),
            expect,
        )
        .map_err(map_bus_error)?;
        // The organization's key exists, and starts to replicate, from the
        // first rule that hashes - a read never makes it. Only a rule that
        // hashes a field the stored one did not needs it now: an edit that
        // keeps its hashes (the UI always sends them) is not held up by a key
        // that has not reached this node yet. Made BEFORE the rule is written,
        // so a key that cannot be made or opened leaves no rule behind that
        // every read would then hide.
        let adds_hash = prepared.adds_hashed_fields();
        if adds_hash {
            let keys = svc.field_hash_keys();
            if keys.info(&key_org).map_err(map_bus_error)?.is_none() {
                require_key_maker(&db, &node_id, &key_org)?;
            }
            keys.get_or_create(&key_org).map_err(map_bus_error)?;
        }
        field_policies::commit_policy(&db, prepared).map_err(map_bus_error)?;
        Ok(adds_hash)
    })
    .await?;
    if adds_hash {
        push_shared_secrets(ctx);
    }
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&actor),
        None,
        "bus.field_policy.set",
        Some(&topic),
        Some(&format!(
            "subject_type={subject_type} subject_id={subject_id} direction={direction} \
             masked={masks} hashed={hashed_count}"
        )),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(BusPayload::FieldPolicySetResponse)
}

/// The code of a refusal on a node that is not an operator.
const OPERATOR_NODE_REQUIRED: &str = "bus.operator_node_required";

/// The code of a refusal on a node whose organization already hashes with a
/// key that has not reached it yet.
const HASH_KEY_NOT_SYNCED: &str = "bus.hash_key_not_synced";

/// Whether this node is on its organization's operator list.
fn node_is_operator(db: &crate::db::DbPool, node_id: &str) -> Result<bool, ProtocolError> {
    repository::node_is_operator(db, node_id).map_err(|e| db_err("node_is_operator", e))
}

/// Rotating an organization's hash key is allowed on an operator node only:
/// the other nodes take a key from operators alone
/// (`mesh::shared_secrets::ingest`), so a key made anywhere else would never
/// reach them. The refusal does not name the node (the text is for the person
/// at the screen; the node id goes to the log).
fn require_operator_node(
    db: &crate::db::DbPool,
    node_id: &str,
    what: &str,
) -> Result<(), ProtocolError> {
    if node_is_operator(db, node_id)? {
        return Ok(());
    }
    tracing::info!(node = %node_id, "refused: {what} needs an operator node");
    Err(ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        format!(
            "{OPERATOR_NODE_REQUIRED}: {what} needs an operator node of the organization and \
             this node is not one; do it from an operator node"
        ),
    ))
}

/// Whether this node may make the organization's FIRST hash key now. Two
/// different refusals, because they have different ways out:
/// - the organization already has rules that hash (so its key exists on some
///   node) and this node has not received it yet: `bus.hash_key_not_synced` -
///   a key made here would be a second key, and the fleet's older one would
///   replace it, leaving the hashes made meanwhile matching nothing. Wait for
///   the synchronization (or check the connection to the operator node);
/// - the organization has no key anywhere and this node is not an operator:
///   `bus.operator_node_required` - it could not hand the key to the others.
fn require_key_maker(
    db: &crate::db::DbPool,
    node_id: &str,
    org_id: &str,
) -> Result<(), ProtocolError> {
    let usage = repository::bus_field_hash_usage(db, org_id)
        .map_err(|e| db_err("bus_field_hash_usage", e))?;
    if usage.rules > 0 {
        tracing::info!(node = %node_id, org = %org_id, "refused: the organization's hash key has not reached this node yet");
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!(
                "{HASH_KEY_NOT_SYNCED}: the organization already hashes fields with a key that \
                 has not reached this node yet; wait for the synchronization or check the \
                 connection to the operator node"
            ),
        ));
    }
    require_operator_node(db, node_id, "the first rule that hashes a field")
}

/// Sends the node's shared secrets, which include the organizations' hash
/// keys, to the trusted peers now instead of at their next connect.
fn push_shared_secrets(ctx: &HandlerContext) {
    if let Some(mesh) = ctx.state.quic_mesh.clone() {
        tokio::spawn(async move { mesh.push_shared_secrets_to_trusted(None).await });
    }
}

fn field_hash_key_wire(
    info: Option<bus::field_hash_key::FieldHashKeyInfo>,
    usage: repository::BusFieldHashUsage,
    can_rotate_here: bool,
) -> BusFieldHashKeyWire {
    BusFieldHashKeyWire {
        can_rotate_here,
        exists: info.is_some(),
        key_version: info.map_or(0, |i| i.key_version),
        created_at_ms: info.map_or(0, |i| i.created_at_ms),
        rotated_at_ms: info.map_or(0, |i| i.rotated_at_ms),
        hashing_rules: usage.rules,
        hashing_topics: usage.topics,
        hashing_instances: usage.instances,
    }
}

/// The organization's hash key without the key: what the rotation window
/// shows before it asks for the confirmation. Admin tier (`bus.admin` and the
/// organization Admin role), like the rotation itself.
async fn field_hash_key_info_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let svc = g.svc.clone();
    let db = ctx.state.db.clone();
    let org_id = g.org_id.clone();
    let node_id = ctx.state.local_node_id.to_string();
    let key = run_blocking(move || {
        let info = svc.field_hash_keys().info(&org_id).map_err(map_bus_error)?;
        let usage = repository::bus_field_hash_usage(&db, &org_id)
            .map_err(|e| db_err("bus_field_hash_usage", e))?;
        let operator = node_is_operator(&db, &node_id)?;
        Ok(field_hash_key_wire(info, usage, operator))
    })
    .await?;
    Ok(BusPayload::FieldHashKeyInfoResponse { key })
}

/// Replaces the organization's hash key. Only an administrator of the bus
/// instance (`bus.admin` and the organization Admin role), only with the
/// version the confirmation named: every hash made with the old key stops
/// matching, in EVERY instance of the organization. Audited as
/// `bus.field_policy.hash_key.rotate` - the versions and the counters of what
/// the rotation affects, never the key. The new key goes to the trusted peers
/// at once.
async fn field_hash_key_rotate_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    expected_key_version: u32,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let svc = g.svc.clone();
    let db = ctx.state.db.clone();
    let org_id = g.org_id.clone();
    let node_id = ctx.state.local_node_id.to_string();
    let result = run_blocking(move || {
        require_operator_node(&db, &node_id, "rotating the hash key")?;
        let usage = repository::bus_field_hash_usage(&db, &org_id)
            .map_err(|e| db_err("bus_field_hash_usage", e))?;
        let info = svc
            .field_hash_keys()
            .rotate(&org_id, expected_key_version)
            .map_err(map_bus_error)?;
        Ok(field_hash_key_wire(Some(info), usage, true))
    })
    .await;
    let outcome = match &result {
        Ok(key) => format!(
            "outcome=ok from_version={expected_key_version} to_version={} rules={} topics={} \
             instances={}",
            key.key_version, key.hashing_rules, key.hashing_topics, key.hashing_instances
        ),
        Err(e) => format!(
            "outcome=refused:{} from_version={expected_key_version}",
            audit_error_code(e)
        ),
    };
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&g.user_id),
        None,
        "bus.field_policy.hash_key.rotate",
        Some(&g.org_id),
        Some(&outcome),
        None,
        Some(&ctx.state.local_node_id),
    );
    let key = result?;
    push_shared_secrets(ctx);
    Ok(BusPayload::FieldHashKeyRotateResponse { key })
}

async fn field_policy_delete_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    subject_type: String,
    subject_id: String,
    direction: String,
    expected_updated_at_ms: Option<i64>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    require_topic_admin(ctx, &g, &topic).await?;
    // Like an ACL clear: any stored id must stay removable.
    require_non_empty_subject_id(&subject_id)?;
    let dir = field_policies::Direction::parse(&direction).ok_or_else(|| {
        ProtocolError::bad_request("bus.invalid_argument: direction must be 'write' or 'read'")
    })?;
    let org_id = g.org_id.clone();
    let actor = g.user_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let (topic2, subject_type2, subject_id2) =
        (topic.clone(), subject_type.clone(), subject_id.clone());
    run_blocking(move || {
        field_policies::delete_policy(
            &db,
            &instance,
            &org_id,
            &topic2,
            &subject_type2,
            &subject_id2,
            dir,
            expected_updated_at_ms,
        )
        .map_err(map_bus_error)
    })
    .await?;
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&actor),
        None,
        "bus.field_policy.delete",
        Some(&topic),
        Some(&format!(
            "subject_type={subject_type:?} subject_id={subject_id:?} direction={direction}"
        )),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(BusPayload::FieldPolicyDeleteResponse)
}

// =============================================================================
// Subject directory and the "how does … see it" preview (B3,
// PLAN-UI-20260923). Both are admin tier: they exist for the windows that
// grant access and write data-hiding rules, which only an administrator has.
// =============================================================================

/// Entries one `SubjectDirectoryResponse` carries at most - a picker shows a
/// short list and the administrator narrows it by typing.
const SUBJECT_DIRECTORY_MAX_ENTRIES: usize = 50;
/// Longest accepted `SubjectDirectoryRequest.query`, in characters.
const SUBJECT_DIRECTORY_QUERY_MAX_CHARS: usize = 200;

/// Users, groups or addons an administrator can name in this instance's
/// topic access list or data-hiding rules, from the caller's organization:
///
/// - `user` - active members of the organization (`org_memberships`),
///   labelled `display_name`, else `username`; never the e-mail address,
///   like every other subject label (`SubjectLabels::user`);
/// - `group` - groups with at least one active member in the organization,
///   with that member count (`repository::list_org_groups`, the rule the
///   addon directory host functions already apply - groups are
///   platform-global and only membership ties one to an organization);
/// - `addon` - enabled, non-native addons that declare a bus host permission
///   (`bus.publish`/`bus.subscribe`) AND to which this instance's permission
///   matrix grants `bus.read` or `bus.write` - exactly the addons whose calls
///   pass the first layer of `InstanceBusAuthorizer::authorize`, so a topic
///   rule written for one of them is a rule that can actually apply. Addons
///   are installed per node, not per organization.
///
/// `query` keeps the entries whose label contains it, case-insensitively.
async fn subject_directory_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    kind: String,
    query: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    if !matches!(kind.as_str(), "user" | "group" | "addon" | "api_key") {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: kind must be 'user', 'group', 'addon' or 'api_key'",
        ));
    }
    if query.chars().count() > SUBJECT_DIRECTORY_QUERY_MAX_CHARS {
        return Err(ProtocolError::bad_request(format!(
            "bus.invalid_argument: query is longer than {SUBJECT_DIRECTORY_QUERY_MAX_CHARS} characters"
        )));
    }
    let checker = ctx.state.permission_checker.clone().ok_or_else(|| {
        tracing::error!("bus subject directory: permission checker not wired");
        ProtocolError::internal("permission checker unavailable")
    })?;
    let db = ctx.state.db.clone();
    let org_id = g.org_id.clone();
    let instance = g.instance.as_str().to_string();
    let needle = query.trim().to_lowercase();
    let (entries, truncated) = run_blocking(move || {
        let mut entries: Vec<BusSubjectWire> = match kind.as_str() {
            "user" => repository::list_org_user_names(&db, &org_id)
                .map_err(|e| db_err("list_org_user_names", e))?
                .into_iter()
                .filter_map(|(id, display_name, username)| {
                    let label = [display_name, username]
                        .into_iter()
                        .find(|v| !v.is_empty())?;
                    Some(BusSubjectWire {
                        subject_type: "user".to_string(),
                        subject_id: id,
                        label,
                        member_count: None,
                        bridge_name: None,
                    })
                })
                .collect(),
            // General keys only: the one kind of key that acts as itself on
            // the bus. A bridge's key is listed with the bridge's name so the
            // picker can say what it belongs to; it is recognised by its
            // verifier, never by the name it was given.
            "api_key" => {
                let mut keys = Vec::new();
                for key in repository::list_api_keys(&db).map_err(|e| db_err("list_api_keys", e))?
                {
                    if key.key_type != "general" {
                        continue;
                    }
                    // A bridge key is listed, with its bridge's name, only for
                    // the organisation and instance the bridge belongs to; the
                    // keys of other organisations' bridges are not shown at all.
                    let bridge_name = if repository::bus_bridges::key_is_bridge_key(&db, &key.uid)
                        .map_err(|e| db_err("key_is_bridge_key", e))?
                    {
                        match repository::bus_bridges::bus_bridge_find_by_key_uid(&db, &key.uid)
                            .map_err(|e| db_err("bus_bridge_find_by_key_uid", e))?
                        {
                            Some(b) if b.org_id == org_id && b.instance_id == instance => {
                                Some(b.name)
                            }
                            _ => continue,
                        }
                    } else {
                        None
                    };
                    keys.push(BusSubjectWire {
                        subject_type: "api_key".to_string(),
                        subject_id: key.uid,
                        label: key.name,
                        member_count: None,
                        bridge_name,
                    });
                }
                keys
            }
            "group" => repository::list_org_groups(&db, &org_id)
                .map_err(|e| db_err("list_org_groups", e))?
                .into_iter()
                .map(|group| BusSubjectWire {
                    subject_type: "group".to_string(),
                    subject_id: group.id,
                    label: group.name,
                    member_count: Some(u32::try_from(group.member_count).unwrap_or(0)),
                    bridge_name: None,
                })
                .collect(),
            _ => repository::list_bus_addon_candidates(&db)
                .map_err(|e| db_err("list_bus_addon_candidates", e))?
                .into_iter()
                .filter(|(addon_id, _)| {
                    [PERM_READ, PERM_WRITE]
                        .into_iter()
                        .any(|perm| checker.check(&instance, addon_id, perm, None).is_granted())
                })
                .map(|(addon_id, label)| BusSubjectWire {
                    subject_type: "addon".to_string(),
                    subject_id: addon_id,
                    label,
                    member_count: None,
                    bridge_name: None,
                })
                .collect(),
        };
        if !needle.is_empty() {
            entries.retain(|e| e.label.to_lowercase().contains(&needle));
        }
        entries.sort_by_cached_key(|e| (e.label.to_lowercase(), e.subject_id.clone()));
        let truncated = entries.len() > SUBJECT_DIRECTORY_MAX_ENTRIES;
        entries.truncate(SUBJECT_DIRECTORY_MAX_ENTRIES);
        Ok((entries, truncated))
    })
    .await?;
    Ok(BusPayload::SubjectDirectoryResponse { entries, truncated })
}

/// One record of `topic` as the named subject would read it. The record is
/// read with the CALLER's rights (`BusService::peek`: Consume on the topic,
/// the caller's own read rule already applied, the `bus.messages.browse`
/// audit row), and the subject's effective read rule is applied on top, so
/// the answer is the subject's view narrowed to what the caller may see -
/// never more. The rule is resolved exactly as a real read by that subject
/// would resolve it (`field_policies::resolve`): a user's own rule, else one
/// of its groups', else the topic-wide one; a group's or an addon's own rule,
/// else the topic-wide one; `any` is the topic-wide rule alone.
///
/// Needs the admin tier and admin rights on the topic: the preview reveals
/// what a rule shows, and only someone who may change the rule needs that. A
/// `user` subject must be an active member of the caller's organization -
/// its group memberships decide the answer, and those of someone outside the
/// organization are not the caller's to probe. Audited as
/// `bus.field_policy.preview` with the subject and position only, never the
/// payload.
#[allow(clippy::too_many_arguments)]
async fn field_policy_preview_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    partition: u32,
    offset: u64,
    subject_type: String,
    subject_id: String,
) -> Result<BusPayload, ProtocolError> {
    let result = match gate_admin(ctx, instance_id) {
        Ok(g) => {
            field_policy_preview(
                ctx,
                g,
                topic.clone(),
                partition,
                offset,
                subject_type.clone(),
                subject_id.clone(),
            )
            .await
        }
        Err(e) => Err(e),
    };
    // Every outcome is audited, a refusal too: probing which subjects exist
    // or which records a topic holds leaves a trail. Only validated values
    // enter the row, each quoted, so no request can forge another field.
    let outcome = match &result {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("refused:{}", audit_error_code(e)),
    };
    let shown = |value: &str, valid: bool| {
        if valid {
            value.to_string()
        } else {
            "<invalid>".to_string()
        }
    };
    let _ = repository::log_audit(
        &ctx.state.db,
        ctx.org_context.as_ref().map(|o| o.user_id.as_str()),
        None,
        "bus.field_policy.preview",
        Some(&shown(
            &topic,
            topics::validate_user_topic_name(&topic).is_ok(),
        )),
        Some(&format!(
            "outcome={outcome} subject_type={:?} subject_id={:?} partition={partition} offset={offset}",
            shown(&subject_type, matches!(subject_type.as_str(), "user" | "group" | "addon" | "api_key" | "any")),
            shown(&subject_id, valid_subject_id(&subject_id)),
        )),
        None,
        Some(&ctx.state.local_node_id),
    );
    result
}

/// Whether the caller's own rule leaves the record narrower than the subject
/// would see it: some field the subject is shown reaches the preview with
/// less (hidden) or as another form of its value (masked or hashed by the
/// caller's rule), because the preview applies the subject's rule on top of
/// what the caller already reads. A field the caller sees as it is, or that
/// the subject does not see at all, makes no difference.
fn preview_is_limited(
    caller: &field_policies::FieldPolicy,
    subject: &field_policies::FieldPolicy,
) -> bool {
    subject.fields.iter().any(|field| {
        let seen_by_caller = caller.action(field);
        seen_by_caller != field_policies::FieldAction::Show
            && seen_by_caller != subject.action(field)
    })
}

/// The subject's rule as the preview applies it over the record the caller
/// already reads through its own rule. A field the caller reads masked or
/// hashed is already that value: masking it again is harmless (`mask_text` is
/// idempotent) but hashing it again - or masking a hash, or hashing a mask -
/// would show something no real read ever returns. Such a field is therefore
/// passed on as the caller reads it. When the subject's form of it is the
/// same one that IS the subject's value (the caller's hash is the hash under
/// the organization's key, as the subject's would be); when it differs the
/// view is narrower, which `preview_is_limited` reports.
fn preview_rule_over(
    caller: Option<&field_policies::FieldPolicy>,
    subject: &field_policies::FieldPolicy,
) -> field_policies::FieldPolicy {
    let mut rule = subject.clone();
    let Some(caller) = caller else {
        return rule;
    };
    for field in &subject.fields {
        if matches!(
            caller.action(field),
            field_policies::FieldAction::Mask | field_policies::FieldAction::Hash
        ) {
            rule.masked_fields.remove(field);
            rule.hashed_fields.remove(field);
        }
    }
    rule
}

/// What the preview shows for one field once the subject's rule (`rule`, as
/// `preview_rule_over` composed it) is applied over the caller's own: the
/// caller's mask or hash when the field was already one (it is passed on as
/// read), else the rule's action, with a hash that cannot be made for want of
/// the organization's key shown as the hiding it really is.
fn preview_effective_action(
    caller: Option<&field_policies::FieldPolicy>,
    rule: Option<&field_policies::FieldPolicy>,
    field: &str,
    have_key: bool,
) -> field_policies::FieldAction {
    use field_policies::FieldAction;
    let by_rule = rule.map_or(FieldAction::Show, |rule| rule.action(field));
    if by_rule == FieldAction::Hide {
        return FieldAction::Hide;
    }
    // Already in the payload as the caller reads it (`preview_rule_over` took
    // the rule's own mark off it). A caller's hash without the key never gets
    // here: it was hidden before the preview saw the record.
    if let Some(caller_action) = caller
        .map(|c| c.action(field))
        .filter(|a| matches!(a, FieldAction::Mask | FieldAction::Hash))
    {
        return caller_action;
    }
    if by_rule == FieldAction::Hash && !have_key {
        FieldAction::Hide
    } else {
        by_rule
    }
}

/// The stable code a refusal carries as the first token of its message
/// (`bus.permission_denied`, …), else the coarse protocol code.
fn audit_error_code(e: &ProtocolError) -> String {
    let head = e.message.split(':').next().unwrap_or_default();
    if !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_')
    {
        head.to_string()
    } else {
        format!("{:?}", e.code)
    }
}

/// Longest accepted subject id, in characters.
const SUBJECT_ID_MAX_CHARS: usize = 128;

/// A subject id names a user/group (UUID), an addon (slug), an API key (uid)
/// or the wildcard `*`: ASCII letters, digits and `-_.:@*`, at most
/// `SUBJECT_ID_MAX_CHARS`. Anything else - spaces, `=`, quotes, control
/// characters - could only be an attempt to shape an audit row or a label.
fn valid_subject_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= SUBJECT_ID_MAX_CHARS
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '@' | '*'))
}

fn require_non_empty_subject_id(id: &str) -> Result<(), ProtocolError> {
    if id.is_empty() {
        Err(ProtocolError::bad_request(
            "bus.invalid_argument: subject_id must not be empty",
        ))
    } else {
        Ok(())
    }
}

fn require_valid_subject_id(id: &str) -> Result<(), ProtocolError> {
    if valid_subject_id(id) {
        Ok(())
    } else {
        Err(ProtocolError::bad_request(format!(
            "bus.invalid_argument: subject_id must be 1-{SUBJECT_ID_MAX_CHARS} characters of \
             letters, digits and -_.:@*"
        )))
    }
}

#[allow(clippy::too_many_arguments)]
/// The preview behind the admin gate `field_policy_preview_v1` already
/// passed (and audits, whatever the outcome).
async fn field_policy_preview(
    ctx: &HandlerContext,
    g: Gate,
    topic: String,
    partition: u32,
    offset: u64,
    subject_type: String,
    subject_id: String,
) -> Result<BusPayload, ProtocolError> {
    topics::validate_user_topic_name(&topic).map_err(map_bus_error)?;
    require_valid_subject_id(&subject_id)?;
    if field_policies::PolicySubject::parse(&subject_type, &subject_id).is_none() {
        return Err(ProtocolError::bad_request(format!(
            "bus.invalid_argument: subject_type must be 'user', 'group', 'addon', 'api_key' or \
             'any' (with subject_id '{}')",
            field_policies::SUBJECT_ANY
        )));
    }
    require_topic_admin(ctx, &g, &topic).await?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let db = ctx.state.db.clone();
    let org_id = g.org_id.clone();
    let caller = g.user_id.clone();
    let instance = g.instance.as_str().to_string();
    let (topic2, subject_type2, subject_id2) =
        (topic.clone(), subject_type.clone(), subject_id.clone());
    let (record, applied, limited_by_caller, hash_key_missing) = run_blocking(move || {
        let topic = topic2;
        let subject = field_policies::PolicySubject::parse(&subject_type2, &subject_id2)
            .expect("validated before the blocking task");
        if let field_policies::PolicySubject::Actor(ActorKind::User, user_id) = subject {
            let member = repository::is_active_org_member(&db, &org_id, user_id)
                .map_err(|e| db_err("is_active_org_member", e))?;
            if !member {
                return Err(ProtocolError::not_found(
                    "bus.subject_not_found: no such user in this organization",
                ));
            }
        }
        if let field_policies::PolicySubject::Actor(ActorKind::ApiKey, key_uid) = subject {
            let general = repository::get_api_key_by_uid(&db, key_uid)
                .map_err(|e| db_err("get_api_key_by_uid", e))?
                .is_some_and(|key| key.key_type == "general");
            if !general {
                return Err(ProtocolError::not_found(
                    "bus.subject_not_found: no such general key",
                ));
            }
        }
        let cfg = topics::get_topic(&db, &instance, &org_id, &topic)
            .map_err(map_bus_error)?
            .ok_or_else(|| ProtocolError::not_found(format!("bus.topic_not_found: '{topic}'")))?;
        validate_partition_filter(Some(partition), cfg.partitions, &topic)?;
        let mut rec = svc
            .peek(&bctx, &topic, partition, offset, 1, bus::PEEK_MAX_BYTES)
            .map_err(map_bus_error)?
            .records
            .into_iter()
            .next()
            .filter(|r| r.offset == offset)
            .ok_or_else(|| {
                ProtocolError::not_found(format!(
                    "bus.record_not_found: partition {partition} has no record at offset {offset}"
                ))
            })?;
        let read = field_policies::Direction::Read;
        let subject_rule = field_policies::resolve(&db, &instance, &org_id, &topic, subject, read)
            .map_err(map_bus_error)?;
        let caller_rule = field_policies::resolve(
            &db,
            &instance,
            &org_id,
            &topic,
            field_policies::PolicySubject::Actor(ActorKind::User, &caller),
            read,
        )
        .map_err(map_bus_error)?;
        // A topic checked with an Avro, Protobuf or Thrift pattern (F4 B6): a
        // field is shown whole or left out, so the preview is the record
        // re-encoded for the fields BOTH the subject's rule and the caller's
        // own read show.
        if matches!(
            field_policies::topic_kind(
                &db,
                &instance,
                &org_id,
                &cfg.content_type,
                cfg.schema_id.as_deref()
            )
            .map_err(map_bus_error)?,
            field_policies::TopicKind::Binary { .. }
        ) {
            let shown = |rule: &field_policies::FieldPolicy| -> std::collections::BTreeSet<String> {
                rule.fields
                    .iter()
                    .filter(|f| {
                        !rule.masked_fields.contains(*f) && !rule.hashed_fields.contains(*f)
                    })
                    .cloned()
                    .collect()
            };
            let subject_visible = subject_rule.as_ref().map(shown);
            let caller_visible = caller_rule.as_ref().map(shown);
            let preview = svc
                .preview_binary_record(
                    &bctx,
                    &topic,
                    partition,
                    offset,
                    subject_visible.as_ref(),
                    caller_visible.as_ref(),
                )
                .map_err(map_bus_error)?;
            rec.payload = preview.payload;
            rec.schema_id = preview.schema_id;
            let caller_withheld = preview.caller_withheld;
            let applied = preview
                .fields
                .into_iter()
                .map(|(field, is_shown)| BusFieldActionWire {
                    field,
                    action: if is_shown { "show" } else { "hide" }.to_string(),
                })
                .collect::<Vec<_>>();
            // Also true when subject and caller see the same fields: the fields
            // the caller's own rule withholds are not listed, so the summary
            // must not claim the rules changed nothing.
            let limited_by_caller = caller_withheld
                || match (&caller_visible, &subject_visible) {
                    (None, _) => false,
                    (Some(_), None) => true,
                    (Some(caller), Some(subject)) => !subject.is_subset(caller),
                };
            return Ok((record_to_preview(&rec), applied, limited_by_caller, false));
        }
        let format = bus::payload_format::PayloadFormat::from_content_type(&cfg.content_type);
        let mut key_missing = false;
        // The subject's rule as it is applied over what the caller already
        // reads: the caller's own mask or hash is already in the payload and is
        // composed over, never applied twice (`preview_rule_over`).
        let rule = subject_rule
            .as_ref()
            .map(|rule| preview_rule_over(caller_rule.as_ref(), rule));
        let hash_key = rule
            .as_ref()
            .and_then(|rule| rule.hash_key(svc.field_hash_keys(), &org_id));
        if let Some(rule) = &rule {
            key_missing |= !rule.hashed_fields.is_empty() && hash_key.is_none();
        }
        // Fields of the record as the caller already sees it: a field the
        // caller's own rule hides is not named here either. What each one
        // became is what the payload below shows, not what the subject's rule
        // alone would say: a field the caller reads masked stays that for a
        // subject who hashes it, and a field that should be hashed but cannot
        // be (this node has no key) is hidden.
        let applied = format
            .codec()
            .list_fields(&rec.payload)
            .unwrap_or_default()
            .into_iter()
            .map(|field| {
                let action = preview_effective_action(
                    caller_rule.as_ref(),
                    rule.as_ref(),
                    &field,
                    hash_key.is_some(),
                );
                BusFieldActionWire {
                    field,
                    action: action.as_str().to_string(),
                }
            })
            .collect::<Vec<_>>();
        if let Some(rule) = &rule {
            rec.payload =
                field_policies::project_read(rule, format, &rec.payload, hash_key.as_deref());
        }
        // A hashed field of the caller's own rule is hidden when this node
        // holds no key (yet): the view is narrower than the subject's.
        key_missing |= caller_rule.as_ref().is_some_and(|rule| {
            !rule.hashed_fields.is_empty()
                && rule.hash_key(svc.field_hash_keys(), &org_id).is_none()
        });
        let limited_by_caller = match (&caller_rule, &subject_rule) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(caller), Some(subject)) => preview_is_limited(caller, subject),
        };
        Ok((
            record_to_preview(&rec),
            applied,
            limited_by_caller,
            key_missing,
        ))
    })
    .await?;
    Ok(BusPayload::FieldPolicyPreviewResponse {
        record,
        applied,
        limited_by_caller,
        hash_key_missing,
    })
}

// =============================================================================
// Schema registry (SUM/tentabus/PLAN-F3.md §6). §4.3: List/Get/DerivedGet
// are `gate_read` (reading a schema is not itself privileged - a bound
// schema affects writers, not readers); Register/CompatibilitySet/Delete
// are `gate_admin` (a bound schema can start DLQ-diverting live traffic).
// =============================================================================

fn schema_subject_to_wire(
    info: schema_registry::registry::SubjectInfo,
    used_by_topics: Vec<String>,
    labels: &SubjectLabels,
) -> BusSchemaSubjectWire {
    BusSchemaSubjectWire {
        created_by_label: info.created_by.as_deref().and_then(|a| labels.actor(a)),
        subject: info.subject,
        schema_type: info.schema_type.as_str().to_string(),
        compatibility: info.compatibility.as_str().to_string(),
        deprecated_at_ms: info.deprecated_at_ms,
        latest_version: info.latest_version,
        created_by: info.created_by,
        created_at_ms: info.created_at_ms,
        updated_at_ms: info.updated_at_ms,
        used_by_topics,
    }
}

fn schema_version_to_wire(
    info: schema_registry::registry::VersionInfo,
    labels: &SubjectLabels,
) -> BusSchemaVersionWire {
    BusSchemaVersionWire {
        created_by_label: info.created_by.as_deref().and_then(|a| labels.actor(a)),
        subject: info.subject,
        version: info.version,
        schema_ref_id: info.schema_ref_id,
        content_hash: info.content_hash,
        created_by: info.created_by,
        created_at_ms: info.created_at_ms,
        deprecated_at_ms: info.deprecated_at_ms,
    }
}

async fn schema_subject_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let subjects = run_blocking(move || {
        let subjects = schema_registry::registry::list_subjects(&db, &instance, &org_id)
            .map_err(map_bus_error)?;
        let mut used_by = schema_registry::registry::topics_by_subject(&db, &instance, &org_id)
            .map_err(map_bus_error)?;
        let actors: Vec<String> = subjects
            .iter()
            .filter_map(|s| s.created_by.clone())
            .collect();
        let labels = SubjectLabels::resolve(&db, &org_id, &[], &actors)?;
        Ok(subjects
            .into_iter()
            .map(|info| {
                let topics = used_by.remove(&info.subject).unwrap_or_default();
                schema_subject_to_wire(info, topics, &labels)
            })
            .collect())
    })
    .await?;
    Ok(BusPayload::SchemaSubjectListResponse { subjects })
}

async fn schema_version_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let versions = run_blocking(move || {
        let versions = schema_registry::registry::list_versions(&db, &instance, &org_id, &subject)
            .map_err(map_bus_error)?;
        let actors: Vec<String> = versions
            .iter()
            .filter_map(|v| v.created_by.clone())
            .collect();
        let labels = SubjectLabels::resolve(&db, &org_id, &[], &actors)?;
        Ok(versions
            .into_iter()
            .map(|v| schema_version_to_wire(v, &labels))
            .collect())
    })
    .await?;
    Ok(BusPayload::SchemaVersionListResponse { versions })
}

/// A caller whose read rule restricts a topic checked with the Avro, Protobuf
/// or Thrift pattern `subject` is not served the whole pattern: it would show
/// the names, types and documentation of the fields the rule hides. Such a
/// caller reads the pattern through the record it reads (`SchemaForRecordGet`);
/// the registry's own readers ask for the administrator of each topic the rule
/// is on.
async fn require_pattern_not_hidden(
    ctx: &HandlerContext,
    g: &Gate,
    subject: &str,
) -> Result<(), ProtocolError> {
    let bctx = bus_ctx(g);
    let svc = g.svc.clone();
    let subject = subject.to_string();
    let hiding = run_blocking(move || {
        svc.topics_hiding_pattern_from(&bctx, &subject)
            .map_err(map_bus_error)
    })
    .await?;
    for topic in hiding {
        require_topic_admin(ctx, g, &topic).await?;
    }
    Ok(())
}

async fn schema_get_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
    version: Option<u32>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    require_pattern_not_hidden(ctx, &g, &subject).await?;
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let (schema, schema_text) = run_blocking(move || {
        let (info, schema_text) =
            schema_registry::registry::get(&db, &instance, &org_id, &subject, version)
                .map_err(map_bus_error)?;
        let labels = SubjectLabels::resolve(
            &db,
            &org_id,
            &[],
            &info.created_by.iter().cloned().collect::<Vec<_>>(),
        )?;
        Ok((schema_version_to_wire(info, &labels), schema_text))
    })
    .await?;
    Ok(BusPayload::SchemaGetResponse {
        schema,
        schema_text,
    })
}

async fn schema_derived_get_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
    version: Option<u32>,
    topic: String,
    subject_type: String,
    subject_id: String,
    direction: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    // The derived schema is a rule's projection, and asking for it also
    // tells whether a rule exists for a subject: the topic's administrators
    // only, like the rule list.
    require_topic_admin(ctx, &g, &topic).await?;
    let dir = field_policies::Direction::parse(&direction).ok_or_else(|| {
        ProtocolError::bad_request("bus.invalid_argument: direction must be 'write' or 'read'")
    })?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let schema_text = run_blocking(move || {
        svc.schema_derived_get(
            &bctx,
            &subject,
            version,
            &topic,
            &subject_type,
            &subject_id,
            dir,
        )
        .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::SchemaDerivedGetResponse { schema_text })
}

/// The schema a reader decodes a record of a binary topic with - as the
/// caller itself reads the topic (`BusService::schema_for_reader`): a reader
/// whose rule hides fields gets the sub-schema of what it sees. Read tier
/// plus the topic's own access (`BusAction::Consume`, checked by the service).
async fn schema_for_record_get_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    schema_ref_id: u32,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    topics::validate_user_topic_name(topic.strip_prefix(dlq::DLQ_TOPIC_PREFIX).unwrap_or(&topic))
        .map_err(map_bus_error)?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let schema = run_blocking(move || {
        svc.schema_for_reader(&bctx, &topic, schema_ref_id)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::SchemaForRecordGetResponse {
        schema: tentaflow_protocol::BusRecordSchemaWire {
            subject: schema.subject,
            schema_type: schema.schema_type.as_str().to_string(),
            version: schema.version,
            schema_ref_id: schema.schema_ref_id,
            derived: schema.derived,
            schema_text: schema.schema_text,
        },
    })
}

/// The top-level field names of a binary pattern, for the data-hiding
/// window of a topic checked with it. `gate_read`, like reading the pattern,
/// and refused to a caller a read rule restricts (`require_pattern_not_hidden`).
async fn schema_fields_get_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
    version: Option<u32>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    require_pattern_not_hidden(ctx, &g, &subject).await?;
    let db = ctx.state.db.clone();
    let org_id = g.org_id.clone();
    let instance = g.instance.as_str().to_string();
    let (info, schema_type, fields) = run_blocking(move || {
        schema_registry::registry::top_level_fields(&db, &instance, &org_id, &subject, version)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::SchemaFieldsGetResponse {
        subject: info.subject,
        schema_type: schema_type.as_str().to_string(),
        version: info.version,
        fields,
    })
}

async fn schema_register_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
    schema_type: String,
    schema_text: String,
    compatibility: Option<String>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let kind = schema_registry::SchemaType::parse(&schema_type).ok_or_else(|| {
        ProtocolError::bad_request(format!(
            "bus.invalid_argument: schema_type must be one of {}",
            schema_registry::SchemaType::accepted_list()
        ))
    })?;
    let compat = compatibility
        .as_deref()
        .map(|s| {
            schema_registry::Compatibility::parse(s).ok_or_else(|| {
                ProtocolError::bad_request(
                    "bus.invalid_argument: compatibility must be one of none|backward|forward|full",
                )
            })
        })
        .transpose()?;
    let org_id = g.org_id.clone();
    let actor = g.user_id.clone();
    let actor_for_call = actor.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let subject2 = subject.clone();
    let schema_type_for_audit = schema_type.clone();
    let outcome = run_blocking(move || {
        schema_registry::registry::register(
            &db,
            &instance,
            &org_id,
            &subject2,
            kind,
            &schema_text,
            compat,
            Some(&actor_for_call),
        )
        .map_err(map_bus_error)
    })
    .await?;
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&actor),
        None,
        "bus.schema.register",
        Some(&subject),
        Some(&format!(
            "schema_type={schema_type_for_audit} version={} deduplicated={}",
            outcome.version, outcome.deduplicated
        )),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(BusPayload::SchemaRegisterResponse {
        version: outcome.version,
        schema_ref_id: outcome.schema_ref_id,
        deduplicated: outcome.deduplicated,
        old_spelling_kept: outcome.old_spelling_kept.shown,
        old_spelling_kept_total: u32::try_from(outcome.old_spelling_kept.total).unwrap_or(u32::MAX),
    })
}

async fn schema_compatibility_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
    compatibility: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let compat = schema_registry::Compatibility::parse(&compatibility).ok_or_else(|| {
        ProtocolError::bad_request(
            "bus.invalid_argument: compatibility must be one of none|backward|forward|full",
        )
    })?;
    let org_id = g.org_id.clone();
    let actor = g.user_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let subject2 = subject.clone();
    run_blocking(move || {
        schema_registry::registry::set_compatibility(&db, &instance, &org_id, &subject2, compat)
            .map_err(map_bus_error)
    })
    .await?;
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&actor),
        None,
        "bus.schema.compatibility.set",
        Some(&subject),
        Some(&format!("compatibility={compatibility}")),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(BusPayload::SchemaCompatibilitySetResponse)
}

async fn schema_delete_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: String,
    version: Option<u32>,
    deprecate_only: bool,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let org_id = g.org_id.clone();
    let actor = g.user_id.clone();
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let subject2 = subject.clone();
    let removed_versions = run_blocking(move || {
        schema_registry::registry::delete(
            &db,
            &instance,
            &org_id,
            &subject2,
            version,
            deprecate_only,
        )
        .map_err(map_bus_error)
    })
    .await?;
    // A deprecation is a soft, reversible-in-spirit action (PLAN-F3 owner
    // decision 3); a real delete of one or more immutable versions is not
    // - distinct audit actions so an operator reviewing the log does not
    // have to inspect `details` to tell them apart.
    let (action, details) = if deprecate_only {
        let details = match version {
            Some(v) => format!("deprecated=true version={v}"),
            None => "deprecated=true".to_string(),
        };
        ("bus.schema.deprecate", details)
    } else {
        (
            "bus.schema.delete",
            format!("versions={removed_versions:?}"),
        )
    };
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&actor),
        None,
        action,
        Some(&subject),
        Some(&details),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(BusPayload::SchemaDeleteResponse {
        removed_versions,
        deprecated: deprecate_only,
    })
}

// =============================================================================
// Stats snapshot (PLAN §6.2 StatsSubscribe/StatsEvent, delivered as polling
// instead - see this file's module doc)
// =============================================================================

/// DLQ figures of one source topic for `StatsSnapshot`: records waiting
/// (discarded ones excluded - M1-R2 review N-5, coordinator decision 2), how
/// many of them arrived since `since_ms`, and when the newest arrived. All
/// zero/`None` when `__dlq.<source_topic>` does not exist yet (the source
/// topic has never needed its DLQ) - a normal outcome, not an error - and
/// when this session cannot read the DLQ.
#[derive(Debug, Default, Clone, Copy)]
struct DlqStats {
    depth: u64,
    arrived_since: u64,
    last_at_ms: Option<i64>,
}

fn dlq_stats_for(
    svc: &bus::BusService,
    bctx: &BusCallContext,
    dlq_exists: bool,
    source_topic: &str,
    since_ms: i64,
) -> DlqStats {
    if !dlq_exists {
        return DlqStats::default();
    }
    match svc.dlq_recency(bctx, &dlq::dlq_topic_name(source_topic), since_ms) {
        Ok(r) => DlqStats {
            depth: r.waiting,
            arrived_since: r.arrived_since,
            last_at_ms: r.last_arrival_ms,
        },
        Err(_) => DlqStats::default(),
    }
}

/// "N w ostatniej godzinie" window of `BusTopicStatsWire::dlq_last_hour`.
const DLQ_RECENT_WINDOW_MS: i64 = 60 * 60 * 1000;

async fn stats_snapshot_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let svc = g.svc.clone();
    let instance_id = svc.instance_id().to_string();
    let bctx_groups = bctx.clone();
    let main_db = ctx.state.db.clone();
    let (topics, groups, keys) = run_blocking(move || {
        let mut topics = topics::list_topics(&db, &instance_id, &org_id).map_err(map_bus_error)?;
        // The topics of the bridges are the broker's own, not a figure of the
        // overview.
        topics.retain(|t| !t.name.starts_with(topics::BRIDGE_TOPIC_PREFIX));
        // Filtered here, once, exactly like `GroupList` (hidden `tf-*`
        // groups and groups of topics the caller may not read), so every
        // KPI/lag figure below derived from `groups` - `group_count`,
        // `paused_group_count`, and the per-topic lag loop - agrees with
        // what `GroupList` itself shows (M1-R2 review N-2/N-7, coordinator
        // decisions 3/7).
        let groups = visible_groups(&svc, &bctx_groups, &org_id)?;
        let keys = KeyGroupNames::load(&main_db)?;
        Ok::<_, ProtocolError>((topics, groups, keys))
    })
    .await?;
    let topic_count = topics.len() as u32;
    let dlq_topic_count = topics
        .iter()
        .filter(|t| t.name.starts_with(dlq::DLQ_TOPIC_PREFIX))
        .count() as u32;
    let partition_count_total: u32 = topics.iter().map(|t| t.partitions).sum();
    let group_count = groups.len() as u32;
    let paused_group_count = groups.iter().filter(|g| g.paused).count() as u32;

    // Per-topic KPI breakdown (follow-up toru P task 3). Lag is summed once
    // per GROUP (not per topic × group, `groups` is read once above) to
    // stay O(groups), not O(topics × groups); rates/disk-bytes/dlq_depth
    // are cheap per-topic reads (`topic_rates` is an in-memory lookup,
    // `partition_stats` opens an already-cached `Partition` handle).
    let org_id2 = g.org_id.clone();
    let bctx2 = bctx.clone();
    let svc2 = g.svc.clone();
    type SnapshotParts = (
        Vec<BusTopicStatsWire>,
        Vec<BusGroupStatsWire>,
        u64,
        u64,
        u64,
    );
    let (topics_wire, groups_wire, total_lag, total_dlq_depth, total_bytes_on_disk) =
        run_blocking(move || -> Result<SnapshotParts, ProtocolError> {
            let svc = svc2;
            let dlq_since_ms = bus::now_ms() - DLQ_RECENT_WINDOW_MS;
            let mut lag_by_topic: std::collections::HashMap<String, u64> =
                std::collections::HashMap::new();
            let mut groups_wire = Vec::with_capacity(groups.len());
            for row in &groups {
                // Read without a consumer session (`BusService::group_lag`):
                // this handler is polled every few seconds, and opening a
                // consumer used to overwrite every group's `commit_mode`.
                // A group this session cannot measure here keeps `None` and
                // stays out of the per-topic sum.
                let lag_total = group_lag_total(&svc, &bctx2, &row.group_id, &row.topic);
                let (key_name, key_gone) = keys.of(&row.group_id);
                // Nothing reads for a key that is gone: what waits for its
                // group waits for nobody, so it is no topic's backlog.
                if let (Some(lag), false) = (lag_total, key_gone) {
                    *lag_by_topic.entry(row.topic.clone()).or_insert(0) += lag;
                }
                // The trend is derived from the same lag, so it is shown
                // only to a caller allowed to read that lag here - never
                // "rośnie od …" for a group whose lag the caller may not see.
                let trend = if lag_total.is_some() {
                    svc.lag_trend(&org_id2, &row.group_id, &row.topic)
                } else {
                    bus::lag_history::LagTrend::default()
                };
                groups_wire.push(BusGroupStatsWire {
                    group: row.group_id.clone(),
                    topic: row.topic.clone(),
                    lag_total,
                    paused: row.paused,
                    lag_rising_since_ms: trend.rising_since_ms,
                    consume_rate_per_min: trend.consume_rate_per_min,
                    key_name,
                    key_gone,
                });
            }

            let mut topics_wire = Vec::new();
            let mut total_lag = 0u64;
            let mut total_dlq_depth = 0u64;
            let mut total_bytes_on_disk = 0u64;
            // DLQ topics are listed as their own rows too: their bytes are
            // real disk usage and the UI reconciles the per-topic column with
            // the org-wide total. A DLQ topic has no DLQ of its own, so its
            // `dlq_depth` is 0 and it never feeds `total_dlq_depth`.
            // The DLQs that exist, from the list already in hand - no
            // per-topic lookup.
            let existing: std::collections::HashSet<&str> =
                topics.iter().map(|t| t.name.as_str()).collect();
            for cfg in topics.iter() {
                let is_dlq = cfg.name.starts_with(dlq::DLQ_TOPIC_PREFIX);
                let (msgs_in_per_sec, bytes_in_per_sec) = svc.topic_rates(&org_id2, &cfg.name);
                let topic_bytes_on_disk: u64 = svc
                    .topic_partition_stats(&bctx2, &cfg.name)
                    .map(|parts| parts.iter().map(|s| s.size_bytes).sum())
                    .unwrap_or(0);
                let topic_lag = lag_by_topic.get(&cfg.name).copied().unwrap_or(0);
                let dlq = if is_dlq {
                    DlqStats::default()
                } else {
                    let dlq_exists = existing.contains(dlq::dlq_topic_name(&cfg.name).as_str());
                    dlq_stats_for(&svc, &bctx2, dlq_exists, &cfg.name, dlq_since_ms)
                };

                total_lag += topic_lag;
                total_dlq_depth += dlq.depth;
                total_bytes_on_disk += topic_bytes_on_disk;

                topics_wire.push(BusTopicStatsWire {
                    topic: cfg.name.clone(),
                    msgs_in_per_sec: msgs_in_per_sec.min(u32::MAX as u64) as u32,
                    bytes_in_per_sec,
                    total_bytes_on_disk: topic_bytes_on_disk,
                    total_lag: topic_lag,
                    dlq_depth: dlq.depth,
                    dlq_last_hour: dlq.arrived_since,
                    dlq_last_at_ms: dlq.last_at_ms,
                });
            }
            Ok((
                topics_wire,
                groups_wire,
                total_lag,
                total_dlq_depth,
                total_bytes_on_disk,
            ))
        })
        .await?;

    let total_msgs_in_per_sec: u32 = topics_wire
        .iter()
        .map(|t| t.msgs_in_per_sec)
        .fold(0u32, |acc, v| acc.saturating_add(v));
    let total_bytes_in_per_sec: u64 = topics_wire.iter().map(|t| t.bytes_in_per_sec).sum();

    Ok(BusPayload::StatsSnapshotResponse {
        snapshot: BusStatsSnapshotWire {
            topic_count,
            dlq_topic_count,
            partition_count_total,
            group_count,
            paused_group_count,
            total_msgs_in_per_sec,
            total_bytes_in_per_sec,
            total_bytes_on_disk,
            total_lag,
            total_dlq_depth,
            topics: topics_wire,
            groups: groups_wire,
        },
    })
}

// =============================================================================
// Lag / DLQ history (PLAN-UI-20260923 B1b) - the persisted per-minute samples
// `bus::lag_history` keeps for 24 h on this node.
// =============================================================================

/// Group series one `LagHistoryResponse` carries at most (see the wire doc
/// for the size this bounds).
const LAG_HISTORY_MAX_SERIES: usize = 64;

/// `bus.read`; the service drops every series of a topic the caller may not
/// consume, and hidden `tf-*` groups are dropped here like everywhere else.
async fn lag_history_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: Option<String>,
    group: Option<String>,
    since_ms: Option<i64>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    if topic.is_none() && group.is_none() {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: lag history needs a topic or a group",
        ));
    }
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    let since_ms = since_ms
        .unwrap_or(0)
        .max(bus::now_ms() - bus::lag_history::RETENTION_MS);
    let (groups, dlqs, replica_topics) = run_blocking(move || {
        let (groups, dlqs) = svc
            .lag_history(&bctx, topic.as_deref(), group.as_deref(), since_ms)
            .map_err(map_bus_error)?;
        let replica_topics: std::collections::HashSet<String> = groups
            .iter()
            .map(|s| s.topic.as_str())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .filter(|t| svc.reads_from_replica(&bctx.org_id, t))
            .map(str::to_string)
            .collect();
        Ok((groups, dlqs, replica_topics))
    })
    .await?;
    let mut groups: Vec<_> = groups
        .into_iter()
        .filter(|s| !is_hidden_group(&s.group_id))
        .collect();
    let truncated = groups.len() > LAG_HISTORY_MAX_SERIES;
    groups.truncate(LAG_HISTORY_MAX_SERIES);
    Ok(BusPayload::LagHistoryResponse {
        truncated,
        groups: groups
            .into_iter()
            .map(|s| BusGroupLagSeriesWire {
                from_replica: replica_topics.contains(&s.topic),
                group: s.group_id,
                topic: s.topic,
                samples: s
                    .points
                    .into_iter()
                    .map(|p| BusLagSampleWire {
                        at_ms: p.at_ms,
                        lag_total: p.lag_total,
                        committed_total: p.committed_total,
                    })
                    .collect(),
            })
            .collect(),
        topics: dlqs
            .into_iter()
            .map(|s| BusTopicDlqSeriesWire {
                topic: s.topic,
                samples: s
                    .points
                    .into_iter()
                    .map(|p| BusDlqSampleWire {
                        at_ms: p.at_ms,
                        dlq_depth: p.dlq_depth,
                    })
                    .collect(),
            })
            .collect(),
        sample_interval_ms: u64::try_from(bus::lag_history::SAMPLE_INTERVAL.as_millis())
            .unwrap_or(u64::MAX),
    })
}

// =============================================================================
// Capabilities (permission introspection for the UI, PLAN §8.1 - follow-up
// toru P task 5)
// =============================================================================

/// What a rule on a topic of Avro, Protobuf or Thrift messages may do to a
/// field: a binary record shows it whole or leaves it out.
const BINARY_FIELD_ACTIONS: [field_policies::FieldAction; 1] = [field_policies::FieldAction::Hide];

/// The read-side actions beyond showing a field as it is, which
/// `field_policies::project_read` applies: a field outside the policy's
/// allow-list is removed, a shown one can be masked or hashed.
const FIELD_ACTIONS: [field_policies::FieldAction; 3] = [
    field_policies::FieldAction::Hide,
    field_policies::FieldAction::Mask,
    field_policies::FieldAction::Hash,
];

/// The content type of a topic that carries Avro, Protobuf or Thrift bytes.
const BINARY_CONTENT_TYPE: &str = "application/octet-stream";

/// plan-app-platform §4.4: unlike the rest of this table, `read` here is a
/// HARD gate, not a graceful degrade to "nothing" - the request now names a
/// concrete `instance_id` (no more `resolve_instance_addon_id` guess), so a
/// caller with no read grant on THAT instance, or an instance that does not
/// exist/is disabled, gets the same `PolicyDenied`/`AppUnavailable` every
/// other `gate_read` caller gets. `can_read` itself is therefore always
/// `true` in a successful response: reaching this line already proved it.
async fn capabilities_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let checker = ctx
        .state
        .permission_checker
        .as_ref()
        .ok_or_else(|| ProtocolError::internal("bus.no_permission_checker"))?;
    let can = |p: &str| {
        checker
            .check(g.instance.as_str(), &g.user_id, p, None)
            .is_granted()
    };
    let is_org_admin = ctx.org_context.as_ref().is_some_and(|o| o.has("org.admin"));
    let svc = g.svc.clone();
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let (default_replication_factor, node_count, org_name) = run_blocking(move || {
        let (rf, nodes) = svc.default_replication(&org_id);
        let org_name = crate::services::org::get_organization(&db, &org_id)
            .map_err(|e| db_err("org::get_organization", e.into()))?
            .map(|o| o.name);
        Ok((rf, nodes, org_name))
    })
    .await?;
    let capabilities = BusCapabilitiesWire {
        can_read: true,
        can_write: can(PERM_WRITE),
        // The UI must reflect the DOUBLE LOCK, not just the matrix half, or
        // an operator with delegated bus.admin sees buttons that always 403.
        can_admin: can(PERM_ADMIN) && is_org_admin,
        is_site_admin: SessionAuthKind::Admin.session_satisfies(&ctx.session),
        default_replication_factor,
        node_count,
        bridge_kinds: bus::bridge::supervisor::registered_kinds(),
        // The binary kinds (Avro, Protobuf, Thrift) carry their own encoding
        // and bind to any content type; `application/octet-stream` is the
        // honest one for them, so the creator offers it beside the formats
        // the field policies can parse.
        content_types: bus::payload_format::PayloadFormat::ALL
            .iter()
            .map(|f| f.canonical_content_type().to_string())
            .chain(std::iter::once(BINARY_CONTENT_TYPE.to_string()))
            .collect(),
        schema_types: schema_registry::SchemaType::ALL
            .iter()
            .map(|t| t.as_str().to_string())
            .collect(),
        field_actions: FIELD_ACTIONS
            .iter()
            .map(|a| a.as_str().to_string())
            .collect(),
        binary_field_actions: BINARY_FIELD_ACTIONS
            .iter()
            .map(|a| a.as_str().to_string())
            .collect(),
        org_id: g.org_id.clone(),
        org_name,
    };
    Ok(BusPayload::CapabilitiesResponse { capabilities })
}

// =============================================================================
// M2 replication (SUM/tentabus/PLAN-M2.md §1e/§1f) - node cards, the
// per-partition role matrix, and failover history for the M06 "Partycje i
// repliki" view, plus the two admin mutations (`Reassign`/`LeaderTransfer`).
// =============================================================================

/// `BusReplicaNodeWire::forwarding`: "capable", "lacking" (an older build) or
/// "unknown" (not answered yet, or not a member of the instance).
fn forwarding_wire(forwarding: NodeForwarding) -> &'static str {
    match forwarding {
        NodeForwarding::Capable => "capable",
        NodeForwarding::Lacking => "lacking",
        NodeForwarding::NotAMember | NodeForwarding::Unknown => "unknown",
    }
}

fn replica_node_wire(n: &ReplicaNodeInfo) -> BusReplicaNodeWire {
    BusReplicaNodeWire {
        node_id: n.node_id.clone(),
        label: n.label.clone(),
        environment: n.environment.as_str().to_string(),
        is_local: n.is_local,
        reachable: n.reachable,
        last_heartbeat_ms_ago: n.last_heartbeat_ms_ago,
        leader_count: n.leader_count,
        follower_count: n.follower_count,
        isr_count: n.isr_count,
        forward_capable: false,
        forwarding: None,
    }
}

/// Gives every node of the replica view the name the app already shows for it
/// (`app_route::node_display_name`: this machine's hostname for the local node,
/// the mesh hostname of a peer, then the name the sync registry recorded).
/// A node with no name keeps an EMPTY label, never its id: the screen shows a
/// short id for it.
///
/// Reads the sync registry (SQLite), so it runs on the blocking pool.
fn label_nodes(state: &super::state::AppState, nodes: &mut [BusReplicaNodeWire]) {
    let ids: Vec<String> = nodes.iter().map(|n| n.node_id.clone()).collect();
    let labels = node_labels(state, &ids);
    for node in nodes {
        node.label = labels.get(&node.node_id).cloned().unwrap_or_default();
    }
}

/// The display label of each of `node_ids`, empty where a name would not tell
/// the node apart from another of them (see `disambiguate_node_labels`).
pub(super) fn node_labels(
    state: &super::state::AppState,
    node_ids: &[String],
) -> std::collections::HashMap<String, String> {
    let names: Vec<(String, String)> = node_ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                super::app_route::node_display_name_in(state, id),
            )
        })
        .collect();
    disambiguate_node_labels(names, |id| super::app_route::registry_name_in(state, id))
}

/// Two nodes on one machine share its hostname, and a label that cannot tell
/// two nodes apart is worse than none. Nodes that share one fall back to the
/// name the sync registry holds for them (`registry_name`), and any that still
/// share a label end up with an empty one.
fn disambiguate_node_labels(
    names: Vec<(String, String)>,
    registry_name: impl Fn(&str) -> Option<String>,
) -> std::collections::HashMap<String, String> {
    let shared = |labels: &[(String, String)], name: &str| {
        !name.is_empty() && labels.iter().filter(|(_, other)| other == name).count() > 1
    };
    let mut labels = names;
    let before = labels.clone();
    let hostnames: std::collections::HashSet<&str> =
        before.iter().map(|(_, name)| name.as_str()).collect();
    let mut fell_back = std::collections::HashSet::new();
    for (id, name) in labels.iter_mut() {
        if shared(&before, name) {
            // A registry name that is the shared hostname (or any node's
            // hostname) is that hostname again: it tells nothing apart.
            *name = registry_name(id)
                .filter(|candidate| !hostnames.contains(candidate.as_str()))
                .unwrap_or_default();
            fell_back.insert(id.clone());
        }
    }
    // Only a name that was a fallback gives way to a clash: a node whose own,
    // unique hostname happens to equal another node's registry name keeps it.
    let before = labels.clone();
    for (id, name) in labels.iter_mut() {
        if fell_back.contains(id) && shared(&before, name) {
            name.clear();
        }
    }
    labels.into_iter().collect()
}

fn replica_lag_wire(l: &ReplicaLagInfo) -> BusReplicaLagWire {
    BusReplicaLagWire {
        node_id: l.node_id.clone(),
        lag_bytes: l.lag_bytes,
        lag_ms: l.lag_ms,
        reason: l.reason.clone(),
    }
}

/// 'no_assignment' | 'epoch_fenced' | 'no_isr' - the wire tag for
/// `bus::UnavailableReason` (see `BusPartitionReplicaWire::unavailable_
/// reason`'s doc for why this crosses as a string, not the Rust enum).
fn unavailable_reason_str(r: UnavailableReason) -> &'static str {
    match r {
        UnavailableReason::NoAssignment => "no_assignment",
        UnavailableReason::EpochFenced => "epoch_fenced",
        UnavailableReason::NoIsr => "no_isr",
    }
}

fn partition_replica_wire(p: &PartitionReplicaInfo) -> BusPartitionReplicaWire {
    BusPartitionReplicaWire {
        partition: p.partition,
        leader_node_id: p.leader_node_id.clone(),
        leader_epoch: p.leader_epoch,
        replicas: p.replicas.clone(),
        isr: p.isr.clone(),
        lagging: p.lagging.iter().map(replica_lag_wire).collect(),
        high_watermark: p.high_watermark,
        log_end_offset: p.log_end_offset,
        unavailable_reason: p
            .unavailable_reason
            .map(|r| unavailable_reason_str(r).to_string()),
        preferred_leader_node_id: p.replicas.first().cloned(),
    }
}

/// Audit action a leader promotion/failover (agent S/EL, wave 2 - nothing
/// in THIS build writes it yet) MUST log under, for `replica_list_v1`'s
/// M06 timeline below to find it. Contract (matches `bus::mod`'s own
/// `audit_details(org_id, extra)` helper's output shape exactly, since
/// that code lives in `bus/mod.rs` and already has it in scope):
///
/// - `resource` = the topic name.
/// - `node_id` = the NEW leader (`to_node`), same "author of the row"
///     convention `dispatch/bus.rs`'s own `ctx.state.local_node_id` audit
///     calls use.
/// - `details` = `"org_id=<org> partition=<u32> from_node=<id|-> \
///     from_epoch=<u32> to_epoch=<u32> duration_ms=<u64> reason=<token>"`
///     (space-separated `key=value`, `from_node` literal `-` when there
///     was no prior leader for this partition).
const BUS_FAILOVER_AUDIT_ACTION: &str = "bus.leader.failover";

/// Audit action of a manual leader transfer (`leader_transfer_v1`). Its
/// details: `instance_id=<id> org_id=<org> partition=<u32> from_node=<id|->
/// from_epoch=<u32> target_node_id=<id> leader_epoch=<u32> duration_ms=<u64>`.
const BUS_LEADER_TRANSFER_AUDIT_ACTION: &str = bus::leader_balance::LEADER_TRANSFER_AUDIT_ACTION;

/// `BusFailoverEventWire::reason` of a manual transfer - failover reasons
/// come from the replication layer, a transfer has none of its own.
const LEADER_TRANSFER_REASON: &str = "manual_transfer";

/// Upper bound on `audit_log` rows scanned per `ReplicaList` call - `audit_
/// log` has no `org_id`/tenant column (PLAN-M2 §1f's own note: sourced from
/// the existing table, no new one), so this handler filters by `org_id=`
/// inside `details` in Rust rather than in SQL. A large-but-bounded scan
/// window, not a full-table scan, and never more than one query per
/// request.
const BUS_FAILOVER_AUDIT_SCAN_LIMIT: i64 = 1000;

/// Failover events actually returned to the UI, after org/topic filtering
/// - the M06 timeline is a recent-history strip, not a full audit export
/// (that already exists as the separate, generic audit log viewer).
const BUS_FAILOVER_HISTORY_MAX: usize = 50;

/// A value safe to embed in `key=value` audit details (`parse_audit_kv`).
fn valid_audit_token(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '=')
}

fn parse_audit_kv(details: &str) -> std::collections::HashMap<&str, &str> {
    details
        .split_whitespace()
        .filter_map(|tok| tok.split_once('='))
        .collect()
}

/// `BusFailoverEventWire::reason` of a `bus.leader.transfer` row. An admin's
/// move (and a row from before the audit named a reason) stays
/// `manual_transfer`; the reasons the system and "Rozłóż prowadzenie" write
/// pass through, so the screen can tell an automatic return from a move by
/// hand. Anything else reads as a manual move.
fn transfer_failover_reason(audit_reason: Option<&str>) -> String {
    use crate::bus::leader_balance::POST_UPGRADE_SPREAD_REASON;
    use crate::bus::leader_return::{PREFERRED_RESTORE_REASON, SPLIT_GATHER_REASON};
    match audit_reason {
        Some(
            reason @ (POST_UPGRADE_SPREAD_REASON
            | PREFERRED_RESTORE_REASON
            | SPLIT_GATHER_REASON
            | "rebalance"
            | "rollback"),
        ) => reason.to_string(),
        _ => LEADER_TRANSFER_REASON.to_string(),
    }
}

/// Builds the M06 failover timeline directly from `audit_log` (PLAN-M2 §1f:
/// "no dedicated table") - deliberately independent of whatever a
/// `ReplicationCoordinator::snapshot`'s own `failovers` field returns
/// (wave 1, agent EL owns that implementor), so this list is correct even
/// before/without a coordinator wired up, and does not depend on EL having
/// mirrored the SAME audit rows into its own snapshot type.
///
/// Manual transfers (`bus.leader.transfer`, written by `leader_transfer_v1`
/// with the same `key=value` details plus `target_node_id`) are part of the
/// same timeline - T10's "historia przejęć" lists both - and are the rows
/// that carry an actor, reported as `actor_label`. A transfer row written
/// before its details carried `org_id` cannot be attributed to an org and is
/// skipped, like any other row of a foreign org.
///
/// Rows are matched on `instance_id` as well as `org_id`: two instances of
/// one org may host the same topic name, and their timelines must not mix.
/// A row without `instance_id` (written before the field existed, or by an
/// instance-anonymous `AuditLogReplAudit::new`, which writes `-`) cannot be
/// attributed to an instance and is left out.
///
/// `readable` answers whether the caller may read a topic: a row of a topic
/// they may not read is left out, like the topic's offsets in the partition
/// list, so the timeline does not show what moves inside it.
fn failover_events_from_audit(
    db: &crate::db::DbPool,
    instance_id: &str,
    org_id: &str,
    readable: &dyn Fn(&str) -> bool,
) -> Result<Vec<BusFailoverEventWire>, ProtocolError> {
    let mut rows = Vec::new();
    for action in [BUS_FAILOVER_AUDIT_ACTION, BUS_LEADER_TRANSFER_AUDIT_ACTION] {
        rows.extend(
            repository::list_audit_logs(
                db,
                &crate::db::models::AuditLogFilters {
                    action: Some(action.to_string()),
                    ..Default::default()
                },
                0,
                BUS_FAILOVER_AUDIT_SCAN_LIMIT,
            )
            .map_err(|e| db_err("list_audit_logs(bus.leader.*)", e))?,
        );
    }
    // Newest first across both actions; `id` breaks ties inside one second
    // (the precision `audit_log.timestamp` has).
    rows.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.id.cmp(&a.id)));
    let actors: Vec<String> = rows.iter().filter_map(|r| r.user_id.clone()).collect();
    let labels = SubjectLabels::resolve(db, org_id, &[], &actors)?;

    let mut out = Vec::new();
    for row in rows {
        if out.len() >= BUS_FAILOVER_HISTORY_MAX {
            break;
        }
        let Some(row_topic) = row.resource.clone() else {
            continue;
        };
        let details = row.details.unwrap_or_default();
        let kv = parse_audit_kv(&details);
        if kv.get("org_id").copied() != Some(org_id)
            || kv.get("instance_id").copied() != Some(instance_id)
            || !readable(&row_topic)
        {
            continue;
        }
        let is_transfer = row.action == BUS_LEADER_TRANSFER_AUDIT_ACTION;
        let to_node = if is_transfer {
            kv.get("target_node_id").map(|v| v.to_string())
        } else {
            row.node_id.clone()
        };
        let Some(to_node) = to_node else {
            continue;
        };
        let partition: u32 = kv
            .get("partition")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let from_node = match kv.get("from_node").copied() {
            Some("-") | None => None,
            Some(v) => Some(v.to_string()),
        };
        let from_epoch: u32 = kv
            .get("from_epoch")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let to_epoch: u32 = kv
            .get(if is_transfer {
                "leader_epoch"
            } else {
                "to_epoch"
            })
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let duration_ms: u64 = kv
            .get("duration_ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let reason = if is_transfer {
            transfer_failover_reason(kv.get("reason").copied())
        } else {
            kv.get("reason").copied().unwrap_or("").to_string()
        };
        let actor_label = row.user_id.as_deref().and_then(|u| labels.actor(u));
        // `audit_log.timestamp` is `%Y-%m-%d %H:%M:%S` UTC, second precision
        // (`log_audit_conn`'s own format) - the only precision this table
        // has, not a limitation introduced here.
        let at_ms = chrono::NaiveDateTime::parse_from_str(&row.timestamp, "%Y-%m-%d %H:%M:%S")
            .map(|dt| dt.and_utc().timestamp_millis())
            .unwrap_or(0);
        out.push(BusFailoverEventWire {
            at_ms,
            topic: row_topic,
            partition,
            from_node,
            to_node,
            from_epoch,
            to_epoch,
            duration_ms,
            reason,
            actor_label,
        });
    }
    Ok(out)
}

/// M06 "Partycje i repliki" view: node cards + per-partition role matrix +
/// failover history. `bus.read`, org-scoped.
///
/// With a `ReplicationCoordinator` installed (`BusService::replication()`
/// is `Some`, wave 2, agent EL's `ReplicationManager`), `nodes`/`partitions`
/// come straight from `coordinator.snapshot(org, topic)`. With NONE
/// installed - every build until wave 2 wires one up, and any RF=1
/// deployment forever after - this returns an HONEST single-node snapshot
/// instead of an empty one: this node is the sole replica of every
/// partition it owns (`leader_epoch=0`, `isr=[this node]`), which is
/// exactly M1's real, unreplicated behavior, so the M06 screen has
/// something truthful to show on a single node. `failovers` is read
/// straight from `audit_log` (see `failover_events_from_audit`'s doc),
/// independent of whether a coordinator is installed, and only for the
/// instance-wide call (`topic: None`): the screen polls one call per topic,
/// and each would otherwise rescan the audit log for a history nobody reads.
///
/// Reading is per topic: asking for a topic the caller may not read is
/// refused, and the instance-wide answer leaves such a topic's partitions
/// and leadership history out on both paths.
async fn replica_list_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: Option<String>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    if let Some(name) = topic.as_deref() {
        if !g.svc.topic_access(&bctx, name).0 {
            return Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                format!("bus.permission_denied: read on '{name}'"),
            ));
        }
    }
    let org_id = g.org_id.clone();
    let db = ctx.state.db.clone();
    let local_node_id = ctx.state.local_node_id.to_string();

    let topic_for_snapshot = topic.clone();
    let org_id_for_snapshot = org_id.clone();
    let db_for_snapshot = db.clone();
    let bctx_for_snapshot = bctx.clone();
    let local_node_id_for_snapshot = local_node_id.clone();
    let state_for_labels = ctx.state.clone();
    let svc = g.svc.clone();
    let (nodes, partitions) = run_blocking(move || -> Result<_, ProtocolError> {
        let svc = svc;
        if let Some(coordinator) = svc.replication() {
            let snapshot =
                coordinator.snapshot(&org_id_for_snapshot, topic_for_snapshot.as_deref());
            // Only what is already known of the peers: a card must not wait
            // for a probe.
            let node_ids: Vec<String> = snapshot.nodes.iter().map(|n| n.node_id.clone()).collect();
            let capable = coordinator.node_forwarding(&node_ids, std::time::Duration::ZERO);
            let nodes: Vec<BusReplicaNodeWire> = snapshot
                .nodes
                .iter()
                .zip(capable)
                .map(|(n, forwarding)| BusReplicaNodeWire {
                    forward_capable: forwarding == NodeForwarding::Capable,
                    forwarding: Some(forwarding_wire(forwarding).to_string()),
                    ..replica_node_wire(n)
                })
                .collect();
            let partitions: Vec<BusPartitionReplicaWire> = snapshot
                .partitions
                .iter()
                .filter(|p| svc.topic_access(&bctx_for_snapshot, &p.topic).0)
                .map(partition_replica_wire)
                .collect();
            return Ok((nodes, partitions));
        }
        // Honest RF=1 fallback (module doc above): this node is the sole
        // replica for every partition of every topic in scope.
        let env = crate::services::environment::get_node_environment(&db_for_snapshot);
        let topics_in_scope: Vec<topics::TopicConfig> = match &topic_for_snapshot {
            Some(name) => topics::get_topic(
                &db_for_snapshot,
                svc.instance_id(),
                &org_id_for_snapshot,
                name,
            )
            .map_err(map_bus_error)?
            .into_iter()
            .collect(),
            None => topics::list_topics(&db_for_snapshot, svc.instance_id(), &org_id_for_snapshot)
                .map_err(map_bus_error)?
                .into_iter()
                .filter(|t| !t.name.starts_with(topics::BRIDGE_TOPIC_PREFIX))
                .collect(),
        };
        let mut partition_count = 0u32;
        let mut partitions_wire = Vec::new();
        for cfg in &topics_in_scope {
            // The node-wide view must not fail for a caller refused reading
            // one topic: that topic's offsets are left out, its partitions
            // still count towards what this node leads.
            if topic_for_snapshot.is_none() && !svc.topic_access(&bctx_for_snapshot, &cfg.name).0 {
                partition_count += cfg.partitions;
                continue;
            }
            for partition in 0..cfg.partitions {
                partition_count += 1;
                let stats = svc
                    .partition_stats(&bctx_for_snapshot, &cfg.name, partition)
                    .map_err(map_bus_error)?;
                partitions_wire.push(BusPartitionReplicaWire {
                    partition,
                    leader_node_id: Some(local_node_id_for_snapshot.clone()),
                    leader_epoch: 0,
                    replicas: vec![local_node_id_for_snapshot.clone()],
                    isr: vec![local_node_id_for_snapshot.clone()],
                    lagging: Vec::new(),
                    high_watermark: stats.high_watermark,
                    log_end_offset: stats.high_watermark,
                    unavailable_reason: None,
                    preferred_leader_node_id: Some(local_node_id_for_snapshot.clone()),
                });
            }
        }
        let node = BusReplicaNodeWire {
            node_id: local_node_id_for_snapshot.clone(),
            label: super::app_route::node_display_name_in(
                &state_for_labels,
                &local_node_id_for_snapshot,
            ),
            environment: env.as_str().to_string(),
            is_local: true,
            reachable: true,
            last_heartbeat_ms_ago: Some(0),
            leader_count: partition_count,
            follower_count: 0,
            isr_count: partition_count,
            forward_capable: true,
            forwarding: Some(forwarding_wire(NodeForwarding::Capable).to_string()),
        };
        Ok((vec![node], partitions_wire))
    })
    .await?;

    let state_for_names = ctx.state.clone();
    let nodes = run_blocking(move || {
        let mut nodes = nodes;
        label_nodes(&state_for_names, &mut nodes);
        Ok(nodes)
    })
    .await?;

    let failovers = if topic.is_some() {
        Vec::new()
    } else {
        let instance = g.instance.as_str().to_string();
        let svc = g.svc.clone();
        run_blocking(move || {
            let readable = |name: &str| svc.topic_access(&bctx, name).0;
            failover_events_from_audit(&db, &instance, &org_id, &readable)
        })
        .await?
    };

    Ok(BusPayload::ReplicaListResponse {
        nodes,
        partitions,
        failovers,
    })
}

/// Admin-triggered replica-set change for one partition, or (`partition:
/// None`) every partition of the topic. `gate_admin` (§4.3: "moves data
/// between nodes") - same double-lock tier every other destructive bus
/// mutation runs at, and PLAN-M2 §1f's own `// Admin` annotation on this
/// wire request.
async fn replica_reassign_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    partition: Option<u32>,
    replicas: Vec<String>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let org_id = g.org_id.clone();
    let user_id = g.user_id.clone();
    let db = ctx.state.db.clone();
    let local_node_id = ctx.state.local_node_id.to_string();

    if replicas.is_empty() {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: replicas must not be empty",
        ));
    }

    let topic_for_check = topic.clone();
    let org_id_for_check = org_id.clone();
    let db_for_check = db.clone();
    let instance_for_check = g.instance.as_str().to_string();
    run_blocking(move || {
        topics::get_topic(
            &db_for_check,
            &instance_for_check,
            &org_id_for_check,
            &topic_for_check,
        )
        .map_err(map_bus_error)?
        .ok_or_else(|| {
            ProtocolError::not_found(format!("bus.topic_not_found: '{topic_for_check}'"))
        })
        .map(|_| ())
    })
    .await?;
    // Choosing which nodes hold a topic's copies is administration of that
    // topic, as moving its leadership is (`leader_transfer_v1`).
    let svc = g.svc.clone();
    let bctx = bus_ctx(&g);
    let topic_for_access = topic.clone();
    let (_, _, topic_admin) =
        run_blocking(move || Ok(svc.topic_access(&bctx, &topic_for_access))).await?;
    if !topic_admin {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.permission_denied: admin on '{topic}'"),
        ));
    }

    let topic_for_call = topic.clone();
    let org_id_for_call = org_id.clone();
    let replicas_for_call = replicas.clone();
    let svc = g.svc.clone();
    let applied = run_blocking(move || -> Result<u32, ProtocolError> {
        let svc = svc;
        let coordinator = svc.replication().ok_or_else(|| {
            ProtocolError::new(
                ProtocolErrorCode::NotAvailable,
                "bus.replication_disabled: no replication coordinator installed on this node",
            )
        })?;
        coordinator
            .reassign(
                &org_id_for_call,
                &topic_for_call,
                partition,
                &replicas_for_call,
            )
            .map_err(map_repl_error)
    })
    .await?;

    let _ = repository::log_audit(
        &db,
        Some(&user_id),
        None,
        "bus.replica.reassign",
        Some(&topic),
        Some(&format!(
            "partition={} replicas={} applied={applied}",
            partition
                .map(|p| p.to_string())
                .unwrap_or_else(|| "*".to_string()),
            replicas.join(","),
        )),
        None,
        Some(&local_node_id),
    );

    Ok(BusPayload::ReassignResponse { applied })
}

/// Admin-triggered leader transfer for one partition (M03/M06 "Przenieś
/// lidera"). Same tier as `replica_reassign_v1`.
async fn leader_transfer_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    partition: u32,
    target_node_id: String,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let org_id = g.org_id.clone();
    let user_id = g.user_id.clone();
    let db = ctx.state.db.clone();

    if target_node_id.trim().is_empty() {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: target_node_id must not be empty",
        ));
    }
    // The id lands in `key=value` audit details that
    // `failover_events_from_audit` splits on whitespace and `=`; one that
    // contains either could forge or shadow the row's other fields.
    if !valid_audit_token(&target_node_id) {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: target_node_id must not contain whitespace, '=' or \
             control characters",
        ));
    }

    let topic_for_check = topic.clone();
    let org_id_for_check = org_id.clone();
    let db_for_check = db.clone();
    let instance_for_check = g.instance.as_str().to_string();
    run_blocking(move || {
        topics::get_topic(
            &db_for_check,
            &instance_for_check,
            &org_id_for_check,
            &topic_for_check,
        )
        .map_err(map_bus_error)?
        .ok_or_else(|| {
            ProtocolError::not_found(format!("bus.topic_not_found: '{topic_for_check}'"))
        })
        .map(|_| ())
    })
    .await?;
    // Moving a partition's leader is administration OF THIS TOPIC, like
    // changing its settings (`update_topic` authorizes `Admin` on it): a
    // topic ACL that denies someone administration must deny this too.
    let svc = g.svc.clone();
    let bctx = bus_ctx(&g);
    let topic_for_access = topic.clone();
    let (_, _, topic_admin) =
        run_blocking(move || Ok(svc.topic_access(&bctx, &topic_for_access))).await?;
    if !topic_admin {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.permission_denied: admin on '{topic}'"),
        ));
    }

    let topic_for_call = topic.clone();
    let org_id_for_call = org_id.clone();
    let target_for_call = target_node_id.clone();
    let user_for_call = user_id.clone();
    let svc = g.svc.clone();
    let leader_epoch = run_blocking(move || -> Result<u32, ProtocolError> {
        if svc.replication().is_none() {
            return Err(ProtocolError::new(
                ProtocolErrorCode::NotAvailable,
                "bus.replication_disabled: no replication coordinator installed on this node",
            ));
        }
        // The whole topic goes, its dead-letter topic with it: a topic led by
        // two nodes is consumed by neither. One partition's move is audited
        // as `bus.leader.transfer` by the service, as are its rollbacks.
        let run = RunContext {
            actor: Some(&user_for_call),
            reason: "manual",
        };
        let moved = svc
            .move_topic_leadership(run, &org_id_for_call, &topic_for_call, &target_for_call)
            .map_err(map_topic_move_failure)?;
        Ok(moved
            .moved
            .iter()
            .find(|m| m.topic == topic_for_call && m.partition == partition)
            .map(|m| m.leader_epoch)
            .or_else(|| {
                moved
                    .unchanged
                    .iter()
                    .find(|(t, p, _)| *t == topic_for_call && *p == partition)
                    .map(|(_, _, epoch)| *epoch)
            })
            .or_else(|| moved.moved.first().map(|m| m.leader_epoch))
            .unwrap_or(0))
    })
    .await?;

    Ok(BusPayload::LeaderTransferResponse { leader_epoch })
}

/// A failed whole-topic move as the error the client reads: the cause's own
/// code, and what became of the partitions.
fn map_topic_move_failure(failure: TopicMoveFailure) -> ProtocolError {
    if failure.busy {
        return map_leader_balance_error(LeaderBalanceError::Busy);
    }
    let mut error = map_repl_error(failure.cause);
    match failure.status {
        MoveStatus::FailedRolledBack => error
            .message
            .push_str(" (partitions that had moved were handed back: no partition changed node)"),
        MoveStatus::FailedPartial => error.message.push_str(&format!(
            " (these partitions could not be handed back and stay on the target: {}; where \
             these are led is not known: {})",
            failure
                .stranded
                .iter()
                .map(|(topic, partition)| format!("{topic}/{partition}"))
                .collect::<Vec<_>>()
                .join(", "),
            failure
                .unresolved
                .iter()
                .map(|(topic, partition)| format!("{topic}/{partition}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ if !failure.unresolved.is_empty() => error.message.push_str(&format!(
            " (where these are led is not known: {})",
            failure
                .unresolved
                .iter()
                .map(|(topic, partition)| format!("{topic}/{partition}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => error.message.push_str(" (no partition changed node)"),
    }
    error
}

fn map_leader_balance_error(e: LeaderBalanceError) -> ProtocolError {
    match e {
        LeaderBalanceError::ReplicationDisabled => ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            "bus.replication_disabled: no replication coordinator installed on this node",
        ),
        LeaderBalanceError::Busy => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "bus.rebalance_busy: another leader rebalance is running on this node; try again \
             when it has finished",
        ),
        LeaderBalanceError::PlanChanged => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "bus.plan_changed: the plan has changed since it was shown; plan again",
        ),
        LeaderBalanceError::PermissionDenied(topic) => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.permission_denied: admin on '{topic}'"),
        ),
        LeaderBalanceError::Failed(message) => {
            tracing::warn!(error = %message, "leader balance failed");
            ProtocolError::internal("bus.replication_internal_error: the plan could not be made")
        }
    }
}

/// The most moves one apply request may carry: a plan has at most one move
/// per topic of the organisation.
const LEADER_BALANCE_MAX_MOVES: usize = 4096;

/// "Rozłóż prowadzenie", the preview: which topics of the caller's
/// organisation would change leader so that the nodes lead about the same
/// number of partitions, and what stops the others. Changes nothing. Same
/// gate as `leader_transfer_v1`.
async fn leader_balance_plan_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: Option<String>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let svc = g.svc.clone();
    let bctx = bus_ctx(&g);
    let plan = run_blocking(move || {
        let access = |name: &str| svc.topic_access(&bctx, name);
        let own_org = bctx.org_id.clone();
        let can_admin = |org: &str, name: &str| org == own_org && access(name).2;
        let plan = svc
            .leader_balance_plan(Some(&own_org), topic.as_deref(), &can_admin)
            .map_err(map_leader_balance_error)?;
        // A topic the caller may not even read is not named to it.
        let blockers: Vec<BusLeaderBlockerWire> = plan
            .blockers
            .iter()
            .filter(|b| b.org_id == own_org && access(&b.topic).0)
            .map(|b| BusLeaderBlockerWire {
                topic: b.topic.clone(),
                reason: b.reason.clone(),
                node_id: b.node_id.clone(),
            })
            .collect();
        Ok((plan, blockers))
    })
    .await?;
    let (plan, blockers) = plan;
    Ok(BusPayload::LeaderBalancePlanResponse {
        moves: plan
            .moves
            .iter()
            .map(|m| BusLeaderMoveWire {
                topic: m.topic.clone(),
                partitions: m.partitions.clone(),
                from_node_id: m.from.clone(),
                to_node_id: m.to.clone(),
                returns_to_preferred: m.returns_to_preferred,
            })
            .collect(),
        per_node: plan
            .per_node
            .iter()
            .map(|n| BusLeaderLoadWire {
                node_id: n.node_id.clone(),
                partitions_before: n.before,
                partitions_after: n.after,
            })
            .collect(),
        blockers,
    })
}

/// "Rozłóż prowadzenie", the run: applies `moves` if they are still the plan
/// (`bus.plan_changed` otherwise, and nothing moves). Needs admin on every
/// topic it names, as `leader_transfer_v1` does. The moves are audited as
/// `bus.leader.transfer` per partition and one `bus.leader.rebalance`.
async fn leader_balance_apply_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    moves: Vec<BusLeaderMoveWire>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    if moves.len() > LEADER_BALANCE_MAX_MOVES {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: too many moves in one plan",
        ));
    }
    let org_id = g.org_id.clone();
    let user_id = g.user_id.clone();
    let svc = g.svc.clone();
    let bctx = bus_ctx(&g);
    let requested: Vec<RequestedMove> = moves
        .into_iter()
        .map(|m| RequestedMove {
            topic: m.topic,
            partitions: m.partitions,
            from_node_id: m.from_node_id,
            to_node_id: m.to_node_id,
        })
        .collect();
    let results = run_blocking(move || {
        let own_org = bctx.org_id.clone();
        let can_admin = |org: &str, name: &str| org == own_org && svc.topic_access(&bctx, name).2;
        let run = RunContext {
            actor: Some(&user_id),
            reason: "rebalance",
        };
        svc.leader_balance_apply(&org_id, run, &requested, &can_admin)
            .map_err(map_leader_balance_error)
    })
    .await?;
    Ok(BusPayload::LeaderBalanceApplyResponse {
        results: results
            .into_iter()
            .map(|r| BusLeaderMoveResultWire {
                topic: r.topic,
                partitions: r.partitions,
                from_node_id: r.from_node_id,
                to_node_id: r.to_node_id,
                status: r.status.as_str().to_string(),
                error_code: r.error_code,
                detail: r.detail,
            })
            .collect(),
    })
}

// =============================================================================
// Quotas (Admin, per org - full replace; `QuotaGet` reports the real
// configured rates/`max_groups` via `QuotaManager`'s getters, follow-up toru
// P task 7)
// =============================================================================

fn quota_get_v1(ctx: &HandlerContext, instance_id: &str) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let q = g.svc.quota();
    Ok(BusPayload::QuotaGetResponse {
        quota: BusQuotaWire {
            max_topics: q.max_topics(&g.org_id),
            max_partitions: q.max_partitions(&g.org_id),
            max_bytes_total: q.max_bytes_total(&g.org_id),
            // Follow-up toru P task 7: `QuotaManager` now has getters for
            // both rates, so `QuotaGet` reports the REAL configured value
            // instead of an unconditional `None`.
            produce_msgs_per_sec: Some(q.produce_msgs_per_sec(&g.org_id)),
            produce_bytes_per_sec: Some(q.produce_bytes_per_sec(&g.org_id)),
            max_groups: q.max_groups(&g.org_id),
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn quota_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    max_topics: u32,
    max_partitions: u32,
    max_bytes_total: u64,
    produce_msgs_per_sec: u32,
    produce_bytes_per_sec: u64,
    // `None` = leave `max_groups` unchanged (follow-up toru P task 6/7) -
    // the same "omitted means unchanged" convention `TopicUpdateRequest`
    // already uses, so a client not yet aware of this field cannot
    // silently reset an org's group ceiling to some arbitrary default.
    max_groups: Option<u32>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let max_groups = max_groups.unwrap_or_else(|| g.svc.quota().max_groups(&g.org_id));
    let cfg = quota::QuotaConfig {
        max_topics,
        max_partitions,
        max_bytes_total,
        produce_msgs_per_sec,
        produce_bytes_per_sec,
        max_groups,
    };
    // Persisted BEFORE it is applied in memory, and fatal if it fails: a
    // quota that is live on this engine but absent from `bus_org_quotas`
    // reverts to `QuotaConfig::default()` at the next restart with nothing
    // to signal it did - the exact silent regression this table exists to
    // close. Written through the ENGINE's own pool (`BusService::db`), the
    // one `BusService::new` reads back at startup.
    quota::persist_org_quota(g.svc.db(), g.svc.instance_id(), &g.org_id, cfg)
        .map_err(map_bus_error)?;
    g.svc.quota().set_org_quota(&g.org_id, cfg);
    // Not in PLAN §8.2's literal audit-action list (quotas are absent from
    // it entirely) - added anyway because every OTHER admin mutation in
    // this file has an audit row, and a silent quota change would be the
    // one exception to that pattern rather than a deliberate omission.
    let _ = repository::log_audit(
        &ctx.state.db,
        Some(&g.user_id),
        None,
        "bus.quota.set",
        None,
        Some(&format!(
            "max_topics={max_topics} max_partitions={max_partitions} max_bytes_total={max_bytes_total} \
             produce_msgs_per_sec={produce_msgs_per_sec} produce_bytes_per_sec={produce_bytes_per_sec} \
             max_groups={max_groups}"
        )),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(BusPayload::QuotaSetResponse {
        quota: BusQuotaWire {
            max_topics,
            max_partitions,
            max_bytes_total,
            produce_msgs_per_sec: Some(produce_msgs_per_sec),
            produce_bytes_per_sec: Some(produce_bytes_per_sec),
            max_groups,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::groups;
    use tentaflow_protocol::{
        BusBridgeConfigWire, BusBridgeDetailWire, BusBridgeRouteWire, BusBridgeSecretValue,
    };

    #[test]
    fn a_comparison_that_gave_up_maps_beside_an_incompatibility() {
        let compare = |e: BusServiceError| map_bus_error(e);
        let incompatible = compare(BusServiceError::SchemaIncompatible {
            subject: "s".into(),
            mode: "backward",
            detail: "d".into(),
        });
        let too_complex = compare(BusServiceError::SchemaCompareTooComplex {
            subject: "s".into(),
            mode: "backward",
            detail: "d".into(),
        });
        assert_eq!(too_complex.code, incompatible.code);
        assert!(too_complex
            .message
            .starts_with("bus.schema_compare_too_complex: 's' mode=backward"));
    }
    #[test]
    fn nodes_sharing_a_hostname_fall_back_to_their_registry_name_then_to_none() {
        let ids = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(i, n)| (i.to_string(), n.to_string()))
                .collect()
        };
        let none = |_: &str| None;
        let unique = disambiguate_node_labels(ids(&[("a", "mini"), ("b", "")]), none);
        assert_eq!((unique["a"].as_str(), unique["b"].as_str()), ("mini", ""));

        let registry = |id: &str| (id == "a").then(|| "node A".to_string());
        let shared = disambiguate_node_labels(ids(&[("a", "mini"), ("b", "mini")]), registry);
        assert_eq!((shared["a"].as_str(), shared["b"].as_str()), ("node A", ""));

        let same = |_: &str| Some("one".to_string());
        let clash = disambiguate_node_labels(ids(&[("a", "mini"), ("b", "mini")]), same);
        assert_eq!((clash["a"].as_str(), clash["b"].as_str()), ("", ""));

        // A registry name that is the very hostname the nodes share names
        // nobody: the other node's registry (which has no name for itself)
        // would otherwise show one of them under the shared name.
        let echoes = |id: &str| (id == "a").then(|| "mini".to_string());
        let echoed = disambiguate_node_labels(ids(&[("a", "mini"), ("b", "mini")]), echoes);
        assert_eq!((echoed["a"].as_str(), echoed["b"].as_str()), ("", ""));

        // A fallback that lands on another node's own, unique hostname gives
        // way; the node that owns the hostname keeps it.
        let lands_on_c = |id: &str| (id == "a").then(|| "node C".to_string());
        let kept = disambiguate_node_labels(
            ids(&[("a", "mini"), ("b", "mini"), ("c", "node C")]),
            lands_on_c,
        );
        assert_eq!(
            (kept["a"].as_str(), kept["b"].as_str(), kept["c"].as_str()),
            ("", "", "node C")
        );
    }

    use crate::db::models::AuditLogFilters;
    use crate::db::DbPool;
    use std::sync::{Mutex, OnceLock};
    use tentaflow_protocol::SessionAuth;

    /// The `BusInstanceId` the whole test binary's shared engine runs as.
    /// Every fixture resolves through `bus::instance(&fixture_instance_id())`;
    /// `bus::global()` was deleted in W8 once its last production caller went
    /// away, so there is no longer a way to reach "whichever engine happens to
    /// be the only one running". See `bus_fixture`'s doc for why one shared
    /// engine is used process-wide.
    fn fixture_instance_id() -> bus::instance::BusInstanceId {
        bus::instance::BusInstanceId::parse("tentabus-00000001").expect("valid instance id")
    }

    /// The `PermissionChecker` backing the shared engine's
    /// `InstanceBusAuthorizer` - kept in its own `OnceLock` (not
    /// just built inside `bus_fixture` and dropped) so `seed_membership`
    /// can reach the SAME instance to grant a permission and refresh it;
    /// building a second `PermissionChecker` over the same `db` would grant
    /// into the right table but never invalidate the cache the live
    /// authorizer actually reads from.
    fn shared_checker(db: &DbPool) -> std::sync::Arc<crate::addon::permissions::PermissionChecker> {
        static CHECKER: OnceLock<std::sync::Arc<crate::addon::permissions::PermissionChecker>> =
            OnceLock::new();
        CHECKER
            .get_or_init(|| {
                std::sync::Arc::new(crate::addon::permissions::PermissionChecker::new(
                    db.clone(),
                ))
            })
            .clone()
    }

    /// Builds an `Arc<AppState>` sharing `db` and its `shared_checker` - the
    /// same wiring `handler_ctx` needs for a request `HandlerContext` and
    /// `bus_fixture` needs for `app_gate::test_support::install_app_instance`
    /// (which takes `&Arc<AppState>`, not a bare `DbPool`). Factored out so
    /// both call sites build the identical state instead of drifting apart.
    fn test_state(db: &DbPool) -> std::sync::Arc<crate::dispatch::state::AppState> {
        let mut state = crate::dispatch::state::AppState::for_test();
        let checker = shared_checker(db);
        let state_mut =
            std::sync::Arc::get_mut(&mut state).expect("sole owner right after for_test()");
        state_mut.db = db.clone();
        state_mut.permission_checker = Some(checker);
        state
    }

    /// One shared, migrated in-memory DB for every test in this module and
    /// ONE `bus::init` call for the whole test binary - `bus::init`'s
    /// `OnceLock` (like `sync::runtime::init`'s, see `dispatch/environment.
    /// rs`'s `locked_env_fixture`) only honors its FIRST caller's config, so
    /// every test that needs a live `BusService` must share the exact same
    /// `DbPool` a real request's `ctx.state.db` also points at (otherwise
    /// `topics::list_topics(ctx.state.db, ..)` and the service's own writes
    /// would silently disagree about which database is the source of
    /// truth). Serialized with a `Mutex` because several tests here mutate
    /// shared state (topic creation, ACL rows, audit log) that must not
    /// interleave.
    fn bus_fixture() -> (std::sync::MutexGuard<'static, ()>, DbPool) {
        static LOCK: Mutex<()> = Mutex::new(());
        static DB: OnceLock<DbPool> = OnceLock::new();
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let db = DB
            .get_or_init(|| {
                let conn = rusqlite::Connection::open_in_memory().expect("open db");
                crate::db::migrations::run(&conn).expect("run migrations");
                let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
                // The node of `AppState::for_test` is an operator, as the node
                // of a fresh install is (`ensure_local_node_in_sync_identity`):
                // the first hashing rule and a key rotation need one.
                repository::ensure_local_node_in_sync_identity(
                    &db,
                    "test-node",
                    "test-node-public-key",
                    "macos",
                )
                .expect("local node row");
                db
            })
            .clone();
        if bus::instance(&fixture_instance_id()).is_none() {
            let dir = tempfile::tempdir().expect("bus_dir tempdir");
            let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
            crate::bus::db::migrate(&local_conn).expect("migrate local db");
            let local_db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(local_conn));
            let checker = shared_checker(&db);
            let authorizer =
                std::sync::Arc::new(crate::services::bus_authorizer::InstanceBusAuthorizer::new(
                    db.clone(),
                    fixture_instance_id(),
                    checker,
                ));
            bus::init(bus::BusInitConfig {
                instance_id: fixture_instance_id(),
                local_db,
                bus_dir: dir.path().to_path_buf(),
                db: db.clone(),
                authorizer,
                retention_interval: None,
                dedup_expected_rate_per_sec: 10_000,
                partition_handle_lru: None,
                publish_ack_timeout: bus::DEFAULT_PUBLISH_ACK_TIMEOUT,
                settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                    &[7u8; 32],
                ))),
            })
            .expect("bus init");
            // Kept alive for the process (mirrors `locked_env_fixture`'s own
            // `mem::forget` of its tempdir) - `BusService` holds file
            // handles under this path for as long as the singleton lives.
            std::mem::forget(dir);

            // plan-app-platform §7 W7: the dispatch gate now resolves the
            // instance through `gate`/`app_gate::require_instance_permission`
            // + the addon permission matrix, exactly like a real request -
            // so the fixture needs a real, ENABLED `addons` row for
            // `fixture_instance_id()`, not just a live engine. Routed through
            // the shared `app_gate::test_support::install_app_instance`
            // helper (suffix `"00000001"` so the resulting addon_id matches
            // `fixture_instance_id()` exactly) instead of a hand-rolled
            // manifest rewrite + INSERT, now that `test_state` gives this
            // fixture the `Arc<AppState>` that helper needs.
            let state = test_state(&db);
            app_gate::test_support::install_app_instance(
                &state,
                bus::instance::BusInstanceId::PACKAGE_ID,
                "00000001",
                &[],
            );
        }
        (guard, db)
    }

    /// Builds an `OrgContext` carrying only ORG-RBAC flags - as of
    /// plan-app-platform §7 W4 finding 2, `bus.read`/`bus.write`/`bus.admin`
    /// are addon-matrix permissions, not org-RBAC ones, so `perms` here must
    /// never carry them (a test that does would be asserting against a flag
    /// `require_read`/`require_admin` no longer reads at all). The one flag
    /// still meaningful here is `"org.admin"` - the org-role half of
    /// `require_admin`'s double lock; the matrix half is granted separately
    /// through `seed_membership`/`seed_bus_permissions`.
    fn org_context(
        org_id: &str,
        user_id: &str,
        perms: &[&str],
    ) -> crate::services::rbac::OrgContext {
        crate::services::rbac::OrgContext {
            user_id: user_id.to_string(),
            org_id: org_id.to_string(),
            role_id: "test-role".to_string(),
            permissions: perms.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// plan-app-platform §7 W4: grants exactly `perms` through the addon
    /// permission matrix on the shared `bus_fixture` instance for `user_id`
    /// and refreshes the live checker - the real authority `require_read`/
    /// `require_admin`/`InstanceBusAuthorizer` all consult. `seed_membership`
    /// (below) is the common "grant everything" case; this is the partial-
    /// grant primitive it (and `capabilities_v1`'s tests, which need
    /// read-without-admin) build on.
    fn seed_bus_permissions(db: &DbPool, user_id: &str, perms: &[&str]) -> String {
        let org_id = format!("org-{}", uuid::Uuid::new_v4());
        let instance_id = fixture_instance_id();
        for perm in perms {
            crate::db::repository::upsert_permission(
                db,
                instance_id.as_str(),
                "user",
                user_id,
                perm,
                "allow",
                None,
            )
            .unwrap();
        }
        shared_checker(db).refresh_addon(instance_id.as_str());
        org_id
    }

    /// plan-app-platform §7 W4: TentaBus authorization comes from the addon
    /// permission matrix now (`InstanceBusAuthorizer`), not org-RBAC - grants
    /// the full `bus.read`/`bus.write`/`bus.admin` set on the shared
    /// `bus_fixture` instance for `user_id`, instead of seeding an org-RBAC
    /// role/membership row. `role` is accepted but unused - kept so every
    /// one of this file's existing call sites needs no change. Callers that
    /// also exercise `require_admin`'s double lock must additionally pass
    /// `"org.admin"` to `org_context` - this function only grants the
    /// MATRIX half.
    fn seed_membership(db: &DbPool, user_id: &str, _role: &str) -> String {
        seed_bus_permissions(db, user_id, &["bus.read", "bus.write", "bus.admin"])
    }

    fn handler_ctx(db: DbPool, org: crate::services::rbac::OrgContext) -> HandlerContext {
        // `test_state` points `ctx.state.db`/`ctx.state.permission_checker`
        // at the SAME pool `bus::init`/`seed_membership` were wired to (see
        // `bus_fixture`'s doc), otherwise the addon-matrix gate (`gate_read`/
        // `gate_write`/`gate_admin`) reads a checker over an empty,
        // unrelated database and denies everyone.
        let state = test_state(&db);
        HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: *uuid::Uuid::new_v4().as_bytes(),
                role: Some("admin".to_string()),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state,
            org_context: Some(org),
        }
    }

    /// A context that holds the instance tier and the organisation role but
    /// is not a site administrator (`handler_ctx` mints one).
    fn operator_ctx(db: DbPool, org: crate::services::rbac::OrgContext) -> HandlerContext {
        let mut ctx = handler_ctx(db, org);
        ctx.session = SessionAuth::UserSession {
            user_id: *uuid::Uuid::new_v4().as_bytes(),
            role: Some("user".to_string()),
        };
        ctx
    }

    /// Test-only helper: opens a FRESH consumer handle for `(group, topic)`
    /// off the async runtime (`tokio::task::spawn_blocking` - `bus::*`
    /// calls block synchronously, this file's own module-level BLOCKING
    /// doc) and returns its total lag across every subscribed partition.
    /// Opening a new handle each call (rather than keeping one alive
    /// across `.await` points) is deliberate: `lag()` reads the durable
    /// committed offset straight from `GroupOffsetStore`, so a fresh handle
    /// reports the exact same value an existing one would, without the
    /// `Send`-across-await-points friction of holding a live
    /// `ConsumerHandle` in an async test body.
    async fn group_total_lag(
        svc: std::sync::Arc<bus::BusService>,
        bctx: BusCallContext,
        group: String,
        topic: String,
    ) -> u64 {
        tokio::task::spawn_blocking(move || {
            let handle = svc
                .open_consumer(
                    &bctx,
                    &group,
                    std::slice::from_ref(&topic),
                    bus::ConsumerConfig {
                        commit_mode: groups::CommitMode::Explicit,
                    },
                )
                .expect("open consumer for lag check");
            handle.lag().expect("lag").into_iter().map(|(_, l)| l).sum()
        })
        .await
        .expect("blocking lag check task panicked")
    }

    /// Test-only helper: the sorted list of offsets `DlqList` currently
    /// returns for `topic` - used by the discard tests below to assert on
    /// what a discard did/did not remove from the page.
    async fn dlq_list_offsets(ctx: &HandlerContext, topic: String) -> Vec<u64> {
        match dlq_list_v1(
            ctx,
            fixture_instance_id().as_str(),
            topic,
            None,
            vec![],
            10,
            None,
            false,
        )
        .await
        .expect("dlq list")
        {
            BusPayload::DlqListResponse { result } => {
                result.records.iter().map(|r| r.offset).collect()
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn topic_create_denied_without_bus_admin_permission() {
        let (_guard, db) = bus_fixture();
        let org = org_context("org-x", "u-no-perm", &[]);
        let ctx = handler_ctx(db, org);
        let err = topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "orders.created".to_string(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect_err("must be denied without bus.admin");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    #[tokio::test]
    async fn topic_create_and_list_round_trip_with_admin_permission() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        let created = topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create must succeed for an org_admin");
        match created {
            BusPayload::TopicCreateResponse { topic } => {
                assert_eq!(topic.name, topic_name);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let listed = topic_list_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("topic list must succeed");
        match listed {
            BusPayload::TopicListResponse { topics } => {
                assert!(
                    topics.iter().any(|t| t.name == topic_name),
                    "created topic must appear in the list"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// C4's WRITE half: `quota_set_v1` must leave a `bus_org_quotas` row
    /// behind, not only an in-memory `QuotaManager` entry - otherwise a
    /// restart silently reverts the org to `QuotaConfig::default()`, which
    /// is the whole regression the table exists to close. Deleting the
    /// `quota::persist_org_quota` call from the handler makes this fail.
    ///
    /// Asserted through the ENGINE's own pool (`BusService::db`) and then
    /// replayed with the very function `BusService::new` uses, so this
    /// covers "the handler wrote the row" and "the row is the one startup
    /// reads back" together.
    #[tokio::test]
    async fn quota_set_persists_the_org_row_and_it_replays_at_startup() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db.clone(), org);

        let response = quota_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            7,
            70,
            700_000,
            7_000,
            70_000,
            Some(77),
        )
        .expect("quota set must succeed for an org_admin");
        match response {
            BusPayload::QuotaSetResponse { quota } => {
                assert_eq!(quota.max_topics, 7);
                assert_eq!(quota.max_bytes_total, 700_000);
                assert_eq!(quota.max_groups, 77);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let rows = repository::bus_quota_list_for_instance(&db, fixture_instance_id().as_str())
            .expect("read bus_org_quotas back");
        let row = rows
            .iter()
            .find(|r| r.org_id == org_id)
            .expect("quota_set_v1 must have written a bus_org_quotas row for this org");
        assert_eq!(row.max_topics, 7);
        assert_eq!(row.max_partitions, 70);
        assert_eq!(row.max_bytes_total, 700_000);
        assert_eq!(row.produce_msgs_per_sec, 7_000);
        assert_eq!(row.produce_bytes_per_sec, 70_000);
        assert_eq!(row.max_groups, 77);

        // What a restart does: a brand-new, empty manager fed from the same
        // table has to come back with exactly what the operator set.
        let replayed = quota::QuotaManager::new();
        quota::load_persisted_quotas(&db, fixture_instance_id().as_str(), &replayed)
            .expect("replay persisted quotas");
        assert_eq!(replayed.max_topics(&org_id), 7);
        assert_eq!(replayed.max_partitions(&org_id), 70);
        assert_eq!(replayed.max_bytes_total(&org_id), 700_000);
        assert_eq!(replayed.produce_msgs_per_sec(&org_id), 7_000);
        assert_eq!(replayed.produce_bytes_per_sec(&org_id), 70_000);
        assert_eq!(replayed.max_groups(&org_id), 77);
    }

    /// Owner decision B: `durability_class: "critical"` in a create request
    /// resolves to `FsyncBatchFull` server-side (Critical resolves the same
    /// way in every `NodeEnvironment`), and `TopicDetailResponse` reports
    /// both the resolved policy AND the class it derives from - the class
    /// is read back out of the resolved policy, not stored separately, so
    /// this exercises `TopicConfig::durability_class` end to end through
    /// the dispatch layer.
    #[tokio::test]
    async fn topic_create_with_critical_durability_class_shows_up_in_detail() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("critical.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        let created = topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                durability_class: Some("critical".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("topic create must succeed for an org_admin");
        match created {
            BusPayload::TopicCreateResponse { topic } => {
                assert_eq!(topic.durability_class, "critical");
                assert_eq!(topic.durability, "fsync_batch_full");
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let detail = topic_detail_v1(&ctx, fixture_instance_id().as_str(), topic_name.clone())
            .await
            .expect("topic detail must succeed for bus.read");
        match detail {
            BusPayload::TopicDetailResponse { topic, .. } => {
                assert_eq!(topic.durability_class, "critical");
                assert_eq!(topic.durability, "fsync_batch_full");
                assert!(!topic.durability_explicit);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// v143 (`SUM/tentabus/KRYTYK-M1-R5.md` R5-1): `TopicListResponse` rows
    /// carry the same durability/class/explicit trio as `TopicDetail` -
    /// previously the list had none of this at all, so the M01 table could
    /// never show a topic's real durability tier.
    #[tokio::test]
    async fn topic_list_rows_carry_durability_class_and_explicit() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let critical_name = format!("krytyk.crit.{}", uuid::Uuid::new_v4().simple());
        let explicit_name = format!("krytyk.explicit.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            critical_name.clone(),
            BusTopicOptionsWire {
                durability_class: Some("critical".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("create critical topic");
        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            explicit_name.clone(),
            BusTopicOptionsWire {
                durability: Some("os".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("create explicit-override topic");

        let listed = topic_list_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("topic list must succeed");
        match listed {
            BusPayload::TopicListResponse { topics } => {
                let critical = topics
                    .iter()
                    .find(|t| t.name == critical_name)
                    .expect("critical topic must be listed");
                assert_eq!(critical.durability, "fsync_batch_full");
                assert_eq!(critical.durability_class, "critical");
                assert!(!critical.durability_explicit);

                let explicit = topics
                    .iter()
                    .find(|t| t.name == explicit_name)
                    .expect("explicit topic must be listed");
                assert_eq!(explicit.durability, "os");
                assert!(explicit.durability_explicit);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// The R5 P1-2 case (`SUM/tentabus/KRYTYK-M1-R5.md` b.2): an update
    /// that sends ONLY `durability_class` (no explicit `durability`) must
    /// actually downgrade a Critical topic to Standard, through the full
    /// dispatch path - not silently no-op the way the UI's stale-prefill
    /// bug made it look in the critique.
    #[tokio::test]
    async fn topic_update_with_class_only_downgrades_critical_to_standard() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("krytyk.std.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                durability_class: Some("critical".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("create critical topic");

        let updated = topic_update_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                durability_class: Some("standard".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("update to standard class must succeed");
        match updated {
            BusPayload::TopicUpdateResponse { topic } => {
                assert_eq!(
                    topic.durability, "fsync_interval:50",
                    "class-only update must actually change the resolved policy"
                );
                assert_eq!(topic.durability_class, "standard");
                assert!(!topic.durability_explicit);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// `durability: "auto"` on update clears an explicit override and
    /// re-resolves from the topic's current effective class.
    #[tokio::test]
    async fn topic_update_with_auto_durability_clears_explicit_override() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("orders.auto.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                durability: Some("fsync_batch_full".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("create explicit-override topic");

        let after_create =
            topic_detail_v1(&ctx, fixture_instance_id().as_str(), topic_name.clone())
                .await
                .expect("detail after create");
        match after_create {
            BusPayload::TopicDetailResponse { topic, .. } => {
                assert!(topic.durability_explicit);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let updated = topic_update_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                durability: Some("auto".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("auto-reset update must succeed");
        match updated {
            BusPayload::TopicUpdateResponse { topic } => {
                assert!(!topic.durability_explicit);
                // Critical resolves to the same FsyncBatchFull policy in
                // every environment, so the wire policy string is
                // unchanged - only `durability_explicit` flips.
                assert_eq!(topic.durability, "fsync_batch_full");
                assert_eq!(topic.durability_class, "critical");
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn messages_browse_writes_one_audit_row_per_partition_peeked_with_records() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-viewer-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        // Single partition so this browse call maps to EXACTLY one
        // `BusService::peek` call - `peek` (not this handler) audits
        // `bus.messages.browse` once per partition it reads AND actually
        // returns records (follow-up toru P task 1 + P3-5 follow-up,
        // `KRYTYK-M1-R3.md`: an empty read is not a data access, so this
        // test publishes a record first - see
        // `messages_browse_of_an_empty_topic_writes_no_audit_row` for the
        // empty-partition counterpart).
        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, fixture_instance_id().as_str())
            .expect("gate resolves the fixture's enabled instance");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);
        {
            let svc = svc.clone();
            let bctx = bctx.clone();
            let topic_name = topic_name.clone();
            tokio::task::spawn_blocking(move || {
                svc.publish(
                    &bctx,
                    &topic_name,
                    bus::PublishBatch {
                        partition: Some(0),
                        producer: None,
                        records: vec![bus::PublishRecord {
                            key: None,
                            headers: vec![],
                            payload: Bytes::from_static(b"r-0"),
                            timestamp_ms: 0,
                            schema_id: 0,
                            seq: None,
                        }],
                    },
                )
                .expect("publish 1 record");
            })
            .await
            .expect("publish task panicked");
        }

        let before = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.messages.browse".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .expect("list audit logs");

        messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec![],
            10,
            None,
            None,
        )
        .await
        .expect("messages browse must succeed for bus.read");

        let after = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.messages.browse".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .expect("list audit logs");

        assert_eq!(
            after.len(),
            before.len() + 1,
            "exactly one bus.messages.browse row per partition peeked WITH records (one partition here)"
        );
    }

    /// P3-5 follow-up (`KRYTYK-M1-R3.md`, coordinator decision "Decyzje po
    /// R3"): browsing a topic with no records yet must not write a
    /// `bus.messages.browse` row - the concrete regression this closes is 8
    /// audit rows (7 of them `count=0`) for one M08/M05 open on a topic with
    /// data on only one of several partitions.
    #[tokio::test]
    async fn messages_browse_of_an_empty_topic_writes_no_audit_row() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-viewer-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        // `bus_fixture` shares ONE db (behind the module-level `LOCK`) across
        // every test in this file - count before/after rather than asserting
        // the whole log is empty, same pattern as
        // `messages_browse_writes_one_audit_row_per_partition_peeked_with_records`.
        let before = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.messages.browse".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .expect("list audit logs");

        messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec![],
            10,
            None,
            None,
        )
        .await
        .expect("messages browse must succeed for bus.read even with nothing to show");

        let after = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.messages.browse".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .expect("list audit logs");

        assert_eq!(
            after.len(),
            before.len(),
            "browsing an empty topic must not write a bus.messages.browse row"
        );
    }

    /// R3-2 follow-up (`KRYTYK-M1-R3.md`, coordinator decision "Decyzje po
    /// R3"): `partition: Some(3)` must peek ONLY partition 3 - a topic with
    /// records on partitions 0 AND 3 must come back with partition-3
    /// records exclusively and a single `partitions[]` entry, not the old
    /// client-side-filter dead end where the server always answered from
    /// partition 0.
    #[tokio::test]
    async fn messages_browse_with_partition_filter_returns_only_that_partition() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-viewer-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(4),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, fixture_instance_id().as_str())
            .expect("gate resolves the fixture's enabled instance");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);
        for (partition, count) in [(0u32, 5u32), (3u32, 3u32)] {
            let svc = svc.clone();
            let bctx = bctx.clone();
            let topic_name = topic_name.clone();
            tokio::task::spawn_blocking(move || {
                svc.publish(
                    &bctx,
                    &topic_name,
                    bus::PublishBatch {
                        partition: Some(partition),
                        producer: None,
                        records: (0..count)
                            .map(|i| bus::PublishRecord {
                                key: None,
                                headers: vec![],
                                payload: Bytes::from(format!("p{partition}-r{i}")),
                                timestamp_ms: 0,
                                schema_id: 0,
                                seq: None,
                            })
                            .collect(),
                    },
                )
                .expect("publish batch")
            })
            .await
            .expect("publish task panicked");
        }

        let resp = messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec![],
            10,
            Some(3),
            None,
        )
        .await
        .expect("messages browse with a valid partition filter must succeed");

        match resp {
            BusPayload::MessagesBrowseResponse { result } => {
                assert!(
                    !result.records.is_empty(),
                    "partition 3 has records and must not come back empty"
                );
                assert!(
                    result.records.iter().all(|r| r.partition == 3),
                    "partition filter must exclude every other partition's records: {:?}",
                    result
                        .records
                        .iter()
                        .map(|r| r.partition)
                        .collect::<Vec<_>>()
                );
                assert_eq!(
                    result.partitions.len(),
                    1,
                    "partition filter must report exactly the one requested partition, not all 4"
                );
                assert_eq!(result.partitions[0].partition, 3);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// R3-2 follow-up: a partition filter past the topic's actual partition
    /// count must fail loudly with the stable `bus.partition_out_of_range`
    /// wire error code, not silently fall back to "every partition" or a
    /// misleading empty result.
    #[tokio::test]
    async fn messages_browse_with_out_of_range_partition_filter_is_rejected() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-viewer-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(2),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let err = messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec![],
            10,
            Some(2),
            None,
        )
        .await
        .expect_err("partition 2 is out of range for a 2-partition topic (0, 1)");
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
        assert!(
            err.message.contains("bus.partition_out_of_range"),
            "error message must carry the stable bus.partition_out_of_range code: {}",
            err.message
        );
    }

    /// Follow-up toru P task 1: `MessagesBrowse` uses `BusService::peek`, a
    /// stateless read that creates no `bus_groups` row - unlike the earlier
    /// throwaway-consumer implementation, which left one behind per call.
    #[tokio::test]
    async fn messages_browse_leaves_no_bus_groups_row_behind() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-viewer-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let local_db = bus::instance(&fixture_instance_id())
            .expect("bus_fixture initialized")
            .local_db()
            .clone();
        let before = repository::bus_group_list(&local_db, &org_id).expect("list groups");

        messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec![],
            10,
            None,
            None,
        )
        .await
        .expect("messages browse must succeed for bus.read");

        let after = repository::bus_group_list(&local_db, &org_id).expect("list groups");
        assert_eq!(
            after.len(),
            before.len(),
            "a browse must not create any bus_groups row"
        );
    }

    #[tokio::test]
    async fn messages_browse_denied_without_bus_read_permission() {
        let (_guard, db) = bus_fixture();
        let org = org_context("org-y", "u-no-read", &[]);
        let ctx = handler_ctx(db, org);
        let err = messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "some.topic".to_string(),
            None,
            vec![],
            10,
            None,
            None,
        )
        .await
        .expect_err("must be denied without bus.read");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    #[tokio::test]
    async fn messages_browse_with_a_correlation_id_filters_pages_and_audits_only_hits() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-viewer-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());
        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, fixture_instance_id().as_str()).expect("gate");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);
        {
            let (svc, bctx, topic_name) = (svc.clone(), bctx.clone(), topic_name.clone());
            tokio::task::spawn_blocking(move || {
                let record = |payload: &str, id: Option<&str>| bus::PublishRecord {
                    key: None,
                    headers: id
                        .map(|id| vec![("correlation-id".to_string(), Bytes::from(id.to_string()))])
                        .unwrap_or_default(),
                    payload: Bytes::from(payload.to_string()),
                    timestamp_ms: 0,
                    schema_id: 0,
                    seq: None,
                };
                svc.publish(
                    &bctx,
                    &topic_name,
                    bus::PublishBatch {
                        partition: Some(0),
                        producer: None,
                        records: vec![
                            record("a0", Some("chain-a")),
                            record("b0", Some("chain-b")),
                            record("a1", Some("chain-a")),
                        ],
                    },
                )
                .expect("publish")
            })
            .await
            .expect("publish task");
        }

        let browse_rows = || {
            repository::list_audit_logs(
                &db,
                &AuditLogFilters {
                    action: Some("bus.messages.browse".to_string()),
                    ..Default::default()
                },
                0,
                10_000,
            )
            .expect("audit rows")
            .len()
        };
        let browse = |limit: u32, from: Option<u64>, id: &str| {
            let (ctx, topic, id) = (ctx.clone(), topic_name.clone(), id.to_string());
            async move {
                messages_browse_v1(
                    &ctx,
                    fixture_instance_id().as_str(),
                    topic,
                    from,
                    vec![],
                    limit,
                    None,
                    Some(id),
                )
                .await
            }
        };

        let before = browse_rows();
        let miss = match browse(10, None, "nobody").await.expect("browse") {
            BusPayload::MessagesBrowseResponse { result } => result,
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(miss.records.is_empty());
        assert_eq!(
            miss.partitions[0].next_offset, 3,
            "an empty page still says how far the scan went"
        );
        assert!(!miss.has_more);
        assert_eq!(
            browse_rows(),
            before,
            "an empty filtered read writes no audit row"
        );

        let first = match browse(1, None, "chain-a").await.expect("browse") {
            BusPayload::MessagesBrowseResponse { result } => result,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(first.records.len(), 1);
        assert_eq!(first.records[0].offset, 0);
        assert!(first.has_more, "chain-a has a second record past this page");
        assert_eq!(browse_rows(), before + 1);

        let second = match browse(1, Some(first.next_offset), "chain-a")
            .await
            .expect("browse")
        {
            BusPayload::MessagesBrowseResponse { result } => result,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(second.records.len(), 1);
        assert_eq!(second.records[0].offset, 2, "chain-b's record is skipped");

        let err = browse(10, None, "not valid!")
            .await
            .expect_err("an invalid id is a bad request");
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
    }

    #[tokio::test]
    async fn messages_browse_with_a_correlation_id_is_denied_without_bus_read_permission() {
        let (_guard, db) = bus_fixture();
        let org = org_context("org-y", "u-no-read", &[]);
        let ctx = handler_ctx(db, org);
        let err = messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "some.topic".to_string(),
            None,
            vec![],
            10,
            None,
            Some("chain-a".to_string()),
        )
        .await
        .expect_err("must be denied without bus.read");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    /// `bus.read` is not enough: a topic the caller is refused `read` on stays
    /// closed to a correlation-filtered browse, with or without a match.
    #[tokio::test]
    async fn messages_browse_with_a_correlation_id_respects_the_topic_acl() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-acl-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        let topic = format!("closed.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        acl_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic.clone(),
            "user".to_string(),
            user_id,
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("deny read");
        let err = messages_browse_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic,
            None,
            vec![],
            10,
            None,
            Some("chain-a".to_string()),
        )
        .await
        .expect_err("the topic ACL must refuse the filtered read");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    // ---- Capabilities (follow-up toru P task 5) -----------------------

    #[tokio::test]
    async fn capabilities_reports_org_permissions_and_site_admin_tier() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-caps-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.read", "bus.write"]);
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db, org);
        let resp = capabilities_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("capabilities must succeed for any authenticated org session");
        match resp {
            BusPayload::CapabilitiesResponse { capabilities } => {
                assert!(capabilities.can_read);
                assert!(capabilities.can_write);
                assert!(!capabilities.can_admin, "org has no bus.admin permission");
                // No replication coordinator on the fixture: this node is
                // the only replica, exactly what `create_topic` would use.
                assert_eq!(capabilities.default_replication_factor, 1);
                assert_eq!(capabilities.node_count, 1);
                assert_eq!(
                    capabilities.content_types,
                    vec![
                        "application/json",
                        "application/xml",
                        "application/hl7-v2",
                        "application/octet-stream"
                    ]
                );
                assert_eq!(
                    capabilities.schema_types,
                    vec![
                        "json_schema",
                        "avro",
                        "protobuf",
                        "thrift",
                        "xsd",
                        "hl7v2_profile"
                    ]
                );
                assert_eq!(capabilities.field_actions, vec!["hide", "mask", "hash"]);
                assert_eq!(capabilities.binary_field_actions, vec!["hide"]);
                // `handler_ctx` always mints an "admin"-role `UserSession`
                // (see its own doc) - this is the SEPARATE
                // `SessionAuthKind::Admin` site-admin tier, independent of
                // `bus.admin`; both must be readable independently of the
                // other (see `capabilities_is_site_admin_false_for_a_non_
                // admin_role_session` for the opposite case).
                assert!(capabilities.is_site_admin);
                // An organisation this node has no row for keeps its id and
                // has no name to show.
                assert_eq!(capabilities.org_id, org_id);
                assert_eq!(capabilities.org_name, None);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// The access section builds a topic right's id and the REST address a
    /// key is given from the caller's organisation; it names it too.
    #[tokio::test]
    async fn capabilities_name_the_callers_organisation() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-caps-org-{}", uuid::Uuid::new_v4());
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let org = crate::services::org::create_organization(
            &db,
            &format!("Przychodnia Zdrowie {tag}"),
            &format!("przychodnia-{tag}"),
            None,
            None,
            None,
            None,
        )
        .expect("organisation");
        seed_bus_permissions(&db, &user_id, &["bus.read"]);
        let ctx = handler_ctx(db, org_context(&org.org_id, &user_id, &[]));
        match capabilities_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("capabilities")
        {
            BusPayload::CapabilitiesResponse { capabilities } => {
                assert_eq!(capabilities.org_id, org.org_id);
                assert_eq!(
                    capabilities.org_name.as_deref(),
                    Some(format!("Przychodnia Zdrowie {tag}").as_str())
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn capabilities_is_site_admin_false_for_a_non_admin_role_session() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-caps2-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.read"]);
        let org = org_context(&org_id, &user_id, &[]);
        let mut state = crate::dispatch::state::AppState::for_test();
        let checker = shared_checker(&db);
        {
            let state_mut =
                std::sync::Arc::get_mut(&mut state).expect("sole owner right after for_test()");
            state_mut.db = db;
            state_mut.permission_checker = Some(checker);
        }
        let ctx = HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: *uuid::Uuid::new_v4().as_bytes(),
                role: Some("user".to_string()),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state,
            org_context: Some(org),
        };
        let resp = capabilities_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("capabilities must succeed");
        match resp {
            BusPayload::CapabilitiesResponse { capabilities } => {
                assert!(capabilities.can_read);
                assert!(
                    !capabilities.is_site_admin,
                    "role 'user' is not a site admin"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// plan-app-platform §4.4: `capabilities_v1` is now a hard `gate_read`
    /// gate - it resolves the ADDRESSED INSTANCE before it ever looks at
    /// `org_context` (`gate` → `app_gate::require_instance_permission`
    /// checks the instance exists/is enabled first, the caller's org
    /// context second). A fully instance-less DB (this test's setup before
    /// this rewrite) now fails on `AppUnavailable` from that instance
    /// lookup, never reaching the `AuthRequired` check this test means to
    /// exercise. SETUP adapted to `bus_fixture()` (a real installed,
    /// ENABLED instance) so the instance lookup succeeds and the missing
    /// `org_context` is what actually fails the call - the ASSERTION
    /// itself (`AuthRequired`) is unchanged.
    #[tokio::test]
    async fn capabilities_requires_an_org_context() {
        let (_guard, db) = bus_fixture();
        let ctx = HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: *uuid::Uuid::new_v4().as_bytes(),
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: test_state(&db),
            org_context: None,
        };
        let err = capabilities_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect_err("must fail without an org context");
        assert_eq!(err.code, ProtocolErrorCode::AuthRequired);
    }

    // ---- OffsetReset::Earliest (M1-R2 review N-1, coordinator decision 1) --

    /// N-1: `Earliest` used to route through `ConsumerHandle::
    /// seek_to_earliest`, which commits via the ordinary CONSUMER path
    /// (`GroupOffsetStore::commit`) - that path's own monotonicity guard
    /// rejects any move backward with `OffsetRegression`, so resetting to
    /// earliest was IMPOSSIBLE for any group that had ever committed past
    /// offset 0 (i.e. every group an operator would actually want to reset).
    /// It must now go through the same admin `reset_offset` path
    /// (`force_commit` + `bus.offset.reset` audit) every other mode uses.
    #[tokio::test]
    async fn offset_reset_earliest_moves_a_higher_commit_backward_and_lag_grows() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let group_name = "notifier".to_string();
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, fixture_instance_id().as_str())
            .expect("gate resolves the fixture's enabled instance");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);

        // `BusService::publish`/`open_consumer`/`ConsumerHandle::fetch`/
        // `commit` are synchronous and BLOCK (this file's own module-level
        // BLOCKING doc) - calling them directly from a `#[tokio::test]`
        // body panics ("cannot block the current thread from within a
        // runtime"), so every direct engine call below goes through
        // `tokio::task::spawn_blocking`, exactly like the dispatch
        // functions under test already do internally via `run_blocking`.
        {
            let svc = svc.clone();
            let bctx = bctx.clone();
            let topic_name = topic_name.clone();
            let group_name = group_name.clone();
            tokio::task::spawn_blocking(move || {
                svc.publish(
                    &bctx,
                    &topic_name,
                    bus::PublishBatch {
                        partition: Some(0),
                        producer: None,
                        records: (0..5u32)
                            .map(|i| bus::PublishRecord {
                                key: None,
                                headers: vec![],
                                payload: Bytes::from(format!("r-{i}")),
                                timestamp_ms: 0,
                                schema_id: 0,
                                seq: None,
                            })
                            .collect(),
                    },
                )
                .expect("publish 5 records");

                let handle = svc
                    .open_consumer(
                        &bctx,
                        &group_name,
                        std::slice::from_ref(&topic_name),
                        bus::ConsumerConfig {
                            commit_mode: groups::CommitMode::Explicit,
                        },
                    )
                    .expect("open consumer");
                handle.fetch(1024 * 1024, 10).expect("fetch");
                handle
                    .commit(&[(
                        bus::TopicPartition {
                            topic: topic_name.clone(),
                            partition: 0,
                        },
                        5,
                    )])
                    .expect("commit fully caught up");
            })
            .await
            .expect("blocking setup task panicked");
        }

        let lag_before = group_total_lag(
            svc.clone(),
            bctx.clone(),
            group_name.clone(),
            topic_name.clone(),
        )
        .await;
        assert_eq!(lag_before, 0, "fully committed before the reset");

        let resp = offset_reset_v1(
            &ctx,
            fixture_instance_id().as_str(),
            group_name.clone(),
            topic_name.clone(),
            0,
            BusOffsetResetMode::Earliest,
        )
        .await
        .expect(
            "Earliest reset must succeed via the admin reset_offset path, \
             not fail with OffsetRegression",
        );
        match resp {
            BusPayload::OffsetResetResponse { new_offset } => {
                assert_eq!(new_offset, 0);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let lag_after = group_total_lag(svc, bctx, group_name, topic_name).await;
        assert_eq!(
            lag_after, 5,
            "lag must grow back to the full backlog after resetting to earliest"
        );

        let audit = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.offset.reset".to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .expect("list audit logs");
        assert!(
            !audit.is_empty(),
            "Earliest reset must go through the audited admin path, not a bare commit"
        );
    }

    // ---- Hidden `tf-`-prefixed groups (M1-R2 review N-7, decisions 3/7) ----

    /// `GroupList` and `StatsSnapshot`'s group KPI/lag figures must never
    /// surface a `tf-`-prefixed group, even if a `bus_groups` row for one
    /// exists (a leftover from before this filter existed, or any future
    /// internal tool reusing the convention) - defense in depth independent
    /// of `bus::init`'s own leftover-row cleanup.
    #[tokio::test]
    async fn group_list_and_stats_snapshot_hide_tf_prefixed_groups() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, fixture_instance_id().as_str())
            .expect("gate resolves the fixture's enabled instance");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);

        // A real, visible group.
        svc.open_consumer(
            &bctx,
            "billing",
            std::slice::from_ref(&topic_name),
            bus::ConsumerConfig {
                commit_mode: groups::CommitMode::Explicit,
            },
        )
        .expect("open real consumer");

        // A leftover/rogue `tf-`-prefixed row - simulates the retired probe
        // (or any future internal tool) rather than going through
        // `open_consumer` under that name, which nothing in this codebase
        // does anymore.
        repository::bus_group_upsert(
            svc.local_db(),
            &repository::DbBusGroup {
                org_id: org_id.clone(),
                group_id: "tf-system-probe".to_string(),
                topic: topic_name.clone(),
                commit_mode: groups::CommitMode::Explicit.as_str().to_string(),
                paused: false,
                created_at_ms: 0,
                updated_at_ms: 0,
            },
        )
        .expect("insert rogue tf- row");

        let listed = group_list_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("group list");
        let group_ids: Vec<String> = match listed {
            BusPayload::GroupListResponse { groups } => {
                groups.into_iter().map(|g| g.group).collect()
            }
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(
            group_ids.iter().any(|g| g == "billing"),
            "the real group must still be listed"
        );
        assert!(
            group_ids.iter().all(|g| !g.starts_with("tf-")),
            "no tf-prefixed group may ever appear in GroupList, got {group_ids:?}"
        );

        let snapshot = stats_snapshot_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("stats snapshot");
        match snapshot {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                assert_eq!(
                    snapshot.group_count as usize,
                    group_ids.len(),
                    "StatsSnapshot.group_count must equal the filtered GroupList length"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    // ---- DLQ discard (M1-R2 review N-5, coordinator decision 2) -----------

    /// End-to-end: discard hides a record from `DlqList`, decrements
    /// `StatsSnapshot`'s `dlq_depth`, and `DlqRetryAll` skips it - while the
    /// record's bytes remain physically in the DLQ log (M1's engine still
    /// has no per-record delete; only these caller-facing surfaces change).
    #[tokio::test]
    async fn dlq_discard_hides_the_record_retry_all_skips_it_and_depth_drops() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let source_topic = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db.clone(), org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            source_topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                max_delivery_attempts: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, fixture_instance_id().as_str())
            .expect("gate resolves the fixture's enabled instance");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);

        // 3 records, each exhausting its single allowed delivery attempt -
        // the REAL failure path, not a raw publish into the DLQ topic.
        // `publish`/`note_delivery_failure` block synchronously (this
        // file's own module-level BLOCKING doc), so this whole setup runs
        // off the async runtime via `spawn_blocking`, exactly like the
        // dispatch functions under test already do internally.
        {
            let svc = svc.clone();
            let bctx = bctx.clone();
            let source_topic = source_topic.clone();
            tokio::task::spawn_blocking(move || {
                for i in 0..3u64 {
                    svc.publish(
                        &bctx,
                        &source_topic,
                        bus::PublishBatch {
                            partition: Some(0),
                            producer: None,
                            records: vec![bus::PublishRecord {
                                key: None,
                                headers: vec![],
                                payload: Bytes::from(format!("payload-{i}")),
                                timestamp_ms: 0,
                                schema_id: 0,
                                seq: None,
                            }],
                        },
                    )
                    .expect("publish source record");
                    let fetched = bus::FetchedRecordMeta {
                        topic: source_topic.clone(),
                        partition: 0,
                        offset: i,
                        timestamp_ms: 0,
                        key: None,
                        headers: vec![],
                        payload: Bytes::from(format!("payload-{i}")),
                        schema_id: 0,
                    };
                    svc.note_delivery_failure(
                        &bctx,
                        "g",
                        &source_topic,
                        0,
                        i,
                        &fetched,
                        dlq::DlqReason::ConsumerError,
                        "boom",
                    )
                    .expect("note delivery failure sends to dlq");
                }
            })
            .await
            .expect("blocking setup task panicked");
        }

        assert_eq!(
            dlq_list_offsets(&ctx, source_topic.clone()).await,
            vec![0, 1, 2],
            "all 3 records visible before any discard"
        );

        dlq_discard_v1(
            &ctx,
            fixture_instance_id().as_str(),
            source_topic.clone(),
            0,
            1,
        )
        .await
        .expect("discard must succeed");

        assert_eq!(
            dlq_list_offsets(&ctx, source_topic.clone()).await,
            vec![0, 2],
            "a discarded record must not appear in DlqList"
        );

        let snapshot = stats_snapshot_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("stats snapshot");
        let dlq_depth = match snapshot {
            BusPayload::StatsSnapshotResponse { snapshot } => snapshot
                .topics
                .iter()
                .find(|t| t.topic == source_topic)
                .map(|t| t.dlq_depth),
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(
            dlq_depth,
            Some(2),
            "dlq_depth must subtract the discarded offset (3 total - 1 discarded)"
        );

        let retry_all = dlq_retry_all_v1(
            &ctx,
            fixture_instance_id().as_str(),
            source_topic.clone(),
            10,
        )
        .await
        .expect("retry all");
        match retry_all {
            BusPayload::DlqRetryAllResponse {
                retried, failed, ..
            } => {
                assert_eq!(
                    retried, 2,
                    "the discarded record must be skipped, not retried"
                );
                assert_eq!(failed, 0);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // The record's bytes are still physically present in the DLQ log
        // (M1's engine has no per-record delete) - only the surfaces above
        // treat it as gone.
        let dlq_topic = dlq::dlq_topic_name(&source_topic);
        assert!(
            svc.dlq_discarded_offsets(&bctx, &dlq_topic, 0)
                .unwrap()
                .contains(&1),
            "the discard marker itself must still exist"
        );
    }

    // =========================================================================
    // M2 replication (PLAN-M2 §1e/§1f)
    // =========================================================================

    /// Deterministic stand-in for `bus::replication::ReplicationManager`
    /// (wave 1, agent EL - not built yet). Every method NOT exercised by
    /// `replica_list_v1`/`replica_reassign_v1`/`leader_transfer_v1` returns
    /// a harmless value rather than `unimplemented!()`: nothing in this
    /// build calls `role`/`preflight`/`await_acks`/`note_offset_commit`/
    /// `evict_node_from_replica_sets` yet (wave 2, agent S), so a panic
    /// there would fail a test for a code path this fake was never meant
    /// to cover, not a real regression.
    /// What each node says about bridge support when `FakeCoordinator` is
    /// asked (a node not listed is `Capable`). Written only by tests that hold
    /// the `bus_fixture` guard, and the one reader that matters - a create on the
    /// shared instance - holds it too, so the tests cannot interleave.
    static BRIDGE_PEERS: std::sync::Mutex<Vec<(String, bus::NodeForwarding)>> =
        std::sync::Mutex::new(Vec::new());

    struct FakeCoordinator {
        role: std::sync::Mutex<bus::PartitionRole>,
        reassign_applied: u32,
        transfer_epoch: u32,
        snapshot_org: String,
        snapshot_topic: String,
        snapshot: bus::ReplicationSnapshot,
    }

    impl bus::ReplicationCoordinator for FakeCoordinator {
        fn role(&self, _org: &str, _topic: &str, _partition: u32) -> bus::PartitionRole {
            self.role.lock().unwrap().clone()
        }
        fn preflight(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _acks: topics::Acks,
        ) -> Result<u32, ReplError> {
            Ok(0)
        }
        fn await_acks(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _next_offset: u64,
            _acks: topics::Acks,
            _timeout: std::time::Duration,
        ) -> Result<bus::AckOutcome, ReplError> {
            Ok(bus::AckOutcome {
                acked_nodes: 1,
                required: 1,
                hw: 0,
            })
        }
        fn note_offset_commit(
            &self,
            _org: &str,
            _group: &str,
            _topic: &str,
            _partition: u32,
            _offset: u64,
            _attempts: u32,
        ) {
        }
        fn note_dlq_handled(&self, _org: &str, _dlq_topic: &str, _partition: u32, _offset: u64) {}
        fn evict_node_from_replica_sets(
            &self,
            _node_id: &str,
            _reason: &'static str,
        ) -> Result<u32, ReplError> {
            Ok(0)
        }
        fn transfer_leader(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _target: &str,
        ) -> Result<u32, ReplError> {
            Ok(self.transfer_epoch)
        }
        /// Every node takes forwarded requests: a move to it is allowed.
        fn node_forwarding(
            &self,
            nodes: &[String],
            _probe_within: std::time::Duration,
        ) -> Vec<bus::NodeForwarding> {
            vec![bus::NodeForwarding::Capable; nodes.len()]
        }
        /// The partitions of `snapshot_topic`, as the ledger would hold
        /// them: a whole-topic move is made of them.
        fn instance_assignments(
            &self,
        ) -> Result<Vec<bus::replication::assignment::PartitionAssignment>, ReplError> {
            Ok(self
                .snapshot
                .partitions
                .iter()
                .filter(|p| p.topic == self.snapshot_topic)
                .map(|p| bus::replication::assignment::PartitionAssignment {
                    instance_id: fixture_instance_id().as_str().to_string(),
                    org_id: self.snapshot_org.clone(),
                    topic: p.topic.clone(),
                    partition: p.partition,
                    leader_node_id: p.leader_node_id.clone().unwrap_or_default(),
                    replicas: p.replicas.clone(),
                    isr: p.isr.clone(),
                    leader_epoch: p.leader_epoch,
                    updated_at_ms: 0,
                    topic_generation: 1,
                    epoch_slots: Default::default(),
                })
                .collect())
        }
        fn reassign(
            &self,
            _org: &str,
            _topic: &str,
            _partition: Option<u32>,
            _replicas: &[String],
        ) -> Result<u32, ReplError> {
            Ok(self.reassign_applied)
        }
        fn node_bridge_support(
            &self,
            nodes: &[String],
            _probe_within: std::time::Duration,
        ) -> Vec<bus::NodeForwarding> {
            let peers = BRIDGE_PEERS.lock().unwrap();
            nodes
                .iter()
                .map(|n| {
                    peers
                        .iter()
                        .find(|(id, _)| id == n)
                        .map_or(bus::NodeForwarding::Capable, |(_, s)| *s)
                })
                .collect()
        }
        fn snapshot(&self, org: &str, topic: Option<&str>) -> bus::ReplicationSnapshot {
            if org == self.snapshot_org && topic == Some(self.snapshot_topic.as_str()) {
                self.snapshot.clone()
            } else {
                bus::ReplicationSnapshot::default()
            }
        }
    }

    /// A bus instance of its own (the shared fixture's is one process-wide
    /// singleton that must never see a replica role), a coordinator that
    /// answers `role`, and a caller context for it.
    fn replica_fixture(
        suffix: &str,
    ) -> (
        std::sync::Arc<bus::BusService>,
        std::sync::Arc<FakeCoordinator>,
        BusCallContext,
    ) {
        struct AllowAllAuthorizer;
        impl bus::BusAuthorizer for AllowAllAuthorizer {
            fn authorize(
                &self,
                _ctx: &BusCallContext,
                _action: bus::BusAction,
                _topic: &str,
            ) -> Result<(), BusServiceError> {
                Ok(())
            }
            fn authorize_group(
                &self,
                _ctx: &BusCallContext,
                _action: bus::BusAction,
                _topic: &str,
                _group: &str,
            ) -> Result<(), BusServiceError> {
                Ok(())
            }
            fn generation(&self) -> u64 {
                0
            }
        }
        let id = bus::instance::BusInstanceId::parse(&format!("tentabus-{suffix}"))
            .expect("instance id");
        let dir = tempfile::tempdir().expect("bus_dir tempdir");
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db).expect("bus tables");
        let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
        crate::bus::db::migrate(&local_conn).expect("migrate local db");
        let local_db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(local_conn));
        let svc = bus::init(bus::BusInitConfig {
            instance_id: id.clone(),
            local_db,
            bus_dir: dir.path().to_path_buf(),
            db,
            authorizer: std::sync::Arc::new(AllowAllAuthorizer),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: bus::DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("bus init");
        std::mem::forget(dir);
        let coordinator = std::sync::Arc::new(FakeCoordinator {
            role: std::sync::Mutex::new(bus::PartitionRole::Leader { epoch: 1 }),
            reassign_applied: 0,
            transfer_epoch: 0,
            snapshot_org: String::new(),
            snapshot_topic: String::new(),
            snapshot: bus::ReplicationSnapshot::default(),
        });
        let bctx = BusCallContext {
            instance_id: id,
            org_id: "org-1".to_string(),
            actor: Some("u-test".to_string()),
            actor_kind: ActorKind::User,
            correlation_id: None,
            origin: "test".to_string(),
        };
        (svc, coordinator, bctx)
    }

    fn follower_of_b(coordinator: &FakeCoordinator) {
        *coordinator.role.lock().unwrap() = bus::PartitionRole::Follower {
            leader_node_id: "node-b".to_string(),
            epoch: 5,
        };
    }

    /// "Ponów wszystkie" reads the DLQ through the views a replica serves, so
    /// its scan must stop first at a node that does not lead the partition:
    /// otherwise every record it found would come back as a failed retry.
    /// The DLQ does not even exist here, so a scan that got past the leader
    /// check would fail with `topic_not_found` instead.
    #[test]
    fn the_retry_all_scan_on_a_replica_refuses_naming_the_leader() {
        let (svc, coordinator, bctx) = replica_fixture("0000c007");
        follower_of_b(&coordinator);
        svc.set_replication(coordinator);

        let err = retryable_dlq_records(&bctx, "__dlq.orders", 1, 10, 100).unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::Conflict);
        assert_eq!(
            err.message,
            "bus.not_leader: leader_node_id=node-b leader_epoch=5"
        );
    }

    /// The DLQ list on a replica is the leader's: the same waiting records,
    /// minus the ones marked handled, up to the replica's high watermark. The
    /// third record is in the log but past it, and neither side lists it.
    #[test]
    fn the_dlq_list_on_a_replica_matches_the_leaders_up_to_its_high_watermark() {
        let (svc, coordinator, bctx) = replica_fixture("0000c008");
        let source = "labs.replica-dlq";
        svc.create_topic(
            &bctx,
            source,
            topics::TopicOptions {
                partitions: Some(1),
                max_delivery_attempts: Some(1),
                ..Default::default()
            },
        )
        .expect("create source topic");
        let dlq_topic = dlq::dlq_topic_name(source);
        let fail = |i: u64| {
            svc.publish(
                &bctx,
                source,
                bus::PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![bus::PublishRecord {
                        key: None,
                        headers: vec![],
                        payload: Bytes::from(format!("payload-{i}")),
                        timestamp_ms: 0,
                        schema_id: 0,
                        seq: None,
                    }],
                },
            )
            .expect("publish source record");
            let fetched = bus::FetchedRecordMeta {
                topic: source.to_string(),
                partition: 0,
                offset: i,
                timestamp_ms: 0,
                key: None,
                headers: vec![],
                payload: Bytes::from(format!("payload-{i}")),
                schema_id: 0,
            };
            svc.note_delivery_failure(
                &bctx,
                "g",
                source,
                0,
                i,
                &fetched,
                dlq::DlqReason::ConsumerError,
                "boom",
            )
            .expect("note delivery failure sends to dlq");
        };
        fail(0);
        let dlq_part = svc
            .local_partition(&bctx, &dlq_topic, 0)
            .expect("dlq partition");
        dlq_part.set_hw_tracking(tentaflow_bus::HwTracking::Manual);
        fail(1);
        fail(2);
        assert_eq!(dlq_part.log_end_offset(), 3);
        assert_eq!(dlq_part.set_high_watermark(2), 2);
        assert_eq!(dlq_part.set_committed_offset(2), 2);
        svc.set_replication(coordinator.clone());

        let list = |bctx: &BusCallContext| {
            let (records, _, _, partitions) = peek_dlq_newest_first(
                bctx,
                &dlq_topic,
                1,
                &std::collections::HashMap::new(),
                10,
                None,
            )
            .expect("dlq list");
            let oldest_first = peek_topic(
                bctx,
                &dlq_topic,
                1,
                &std::collections::HashMap::new(),
                10,
                None,
                None,
            )
            .expect("dlq list, oldest first");
            let offsets =
                |r: &[bus::FetchedRecordMeta]| r.iter().map(|r| r.offset).collect::<Vec<_>>();
            (offsets(&records), offsets(&oldest_first.0), partitions[0])
        };

        let (newest, oldest, on_leader) = list(&bctx);
        assert_eq!((newest, oldest), (vec![1, 0], vec![0, 1]));
        assert_eq!(
            (on_leader.high_watermark, on_leader.from_replica),
            (2, false)
        );

        svc.dlq_discard(&bctx, &dlq_topic, 0, 0)
            .expect("discard on the leader");
        follower_of_b(&coordinator);
        let (newest, oldest, on_replica) = list(&bctx);
        assert_eq!(
            newest,
            vec![1],
            "the handled record is not listed on the replica either"
        );
        assert_eq!(
            oldest,
            vec![0, 1],
            "the unfiltered read is discard-unaware, as on the leader"
        );
        assert_eq!(
            (on_replica.high_watermark, on_replica.from_replica),
            (2, true)
        );
    }

    /// A node that holds no replica of a DLQ partition refuses its list, also
    /// when nothing waits there: an empty list would pass for an answer.
    #[test]
    fn the_dlq_list_on_a_node_with_no_replica_refuses_even_when_nothing_waits() {
        let (svc, coordinator, bctx) = replica_fixture("0000c009");
        let source = "labs.replica-empty-dlq";
        let cfg = svc
            .create_topic(
                &bctx,
                source,
                topics::TopicOptions {
                    partitions: Some(1),
                    ..Default::default()
                },
            )
            .expect("create source topic");
        svc.ensure_dlq_topic(&bctx, source, &cfg).expect("dlq");
        let dlq_topic = dlq::dlq_topic_name(source);
        let list = |bctx: &BusCallContext| {
            peek_dlq_newest_first(
                bctx,
                &dlq_topic,
                1,
                &std::collections::HashMap::new(),
                10,
                None,
            )
        };

        svc.set_replication(coordinator.clone());
        let (records, _, _, partitions) = list(&bctx).expect("the leader lists nothing");
        assert!(records.is_empty() && !partitions[0].from_replica);

        *coordinator.role.lock().unwrap() = bus::PartitionRole::Unavailable {
            reason: bus::UnavailableReason::NoAssignment,
        };
        let err = list(&bctx).unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::Conflict);
        assert_eq!(err.message, "bus.not_leader: epoch=0");

        follower_of_b(&coordinator);
        let (records, _, _, partitions) = list(&bctx).expect("a replica lists nothing");
        assert!(records.is_empty() && partitions[0].from_replica);
    }

    /// TB-04 K7: a refusal from a replica carries the stable code and, when
    /// the leader is known, `leader_node_id=<id>` as the only "leader" token
    /// after it: the UI reads the first one as the node to point at, so the
    /// Debug rendering (`Some("node-b")`, `None`) it used to get is gone.
    #[test]
    fn a_not_leader_refusal_names_the_leader_as_a_plain_node_id() {
        let named = map_bus_error(BusServiceError::NotLeader {
            leader_node_id: Some("node-b".to_string()),
            leader_epoch: 3,
        });
        assert_eq!(named.code, ProtocolErrorCode::Conflict);
        assert_eq!(
            named.message,
            "bus.not_leader: leader_node_id=node-b leader_epoch=3"
        );
        let unknown = map_bus_error(BusServiceError::NotLeader {
            leader_node_id: None,
            leader_epoch: 0,
        });
        assert_eq!(unknown.code, ProtocolErrorCode::Conflict);
        assert_eq!(unknown.message, "bus.not_leader: epoch=0");
        assert!(!unknown.message.contains("leader_node_id"));
    }

    /// Pure-function coverage for `map_repl_error` (PLAN-M2 §1e) - every
    /// `ReplError` variant must map to the stable `bus.<snake_case>` code
    /// the coordinator report promises (`bus.partition_unavailable`,
    /// `bus.not_enough_replicas`, `bus.not_a_replica`, `bus.not_leader`),
    /// as the FIRST token of `message`, same convention `map_bus_error`
    /// already uses for `BusServiceError`.
    #[test]
    fn map_repl_error_produces_stable_codes() {
        let cases: Vec<(ReplError, ProtocolErrorCode, &str)> = vec![
            (
                ReplError::NoAssignment {
                    topic: "t".to_string(),
                    partition: 0,
                },
                ProtocolErrorCode::NotAvailable,
                "bus.partition_unavailable:",
            ),
            (
                ReplError::NotEnoughReplicas {
                    topic: "t".to_string(),
                    partition: 0,
                    isr: 1,
                    required: 2,
                },
                ProtocolErrorCode::NotAvailable,
                "bus.not_enough_replicas:",
            ),
            (
                ReplError::NotAReplica {
                    topic: "t".to_string(),
                    partition: 0,
                    node_id: "n1".to_string(),
                },
                ProtocolErrorCode::BadRequest,
                "bus.not_a_replica:",
            ),
            (
                ReplError::EpochFenced {
                    have: 3,
                    requested: 2,
                },
                ProtocolErrorCode::Conflict,
                "bus.not_leader:",
            ),
            (
                ReplError::NotPartitionLeader {
                    topic: "t".to_string(),
                    partition: 0,
                    leader: "n1".to_string(),
                    leader_epoch: 7,
                },
                ProtocolErrorCode::Conflict,
                "bus.not_leader: leader_node_id=n1 leader_epoch=7",
            ),
            (
                ReplError::NotPartitionLeader {
                    topic: "t".to_string(),
                    partition: 0,
                    leader: String::new(),
                    leader_epoch: 7,
                },
                ProtocolErrorCode::Conflict,
                "bus.not_leader: epoch=7",
            ),
            (
                ReplError::TransferTargetBehind {
                    topic: "t".to_string(),
                    partition: 0,
                    node_id: "n1".to_string(),
                },
                ProtocolErrorCode::Conflict,
                "bus.transfer_target_behind:",
            ),
            (
                ReplError::TransferBlocked {
                    topic: "t".to_string(),
                    reason: "consumer_group_paused".to_string(),
                },
                ProtocolErrorCode::Conflict,
                "bus.transfer_blocked:",
            ),
            (
                ReplError::TransferOutcomeUnknown {
                    topic: "t".to_string(),
                    partition: 1,
                },
                ProtocolErrorCode::Conflict,
                "bus.transfer_outcome_unknown:",
            ),
            (
                ReplError::TransferRefused {
                    reason: "environment_mismatch".to_string(),
                },
                ProtocolErrorCode::Conflict,
                "bus.transfer_refused:",
            ),
            (
                ReplError::NodeWithoutForwarding {
                    node_id: "n2".to_string(),
                },
                ProtocolErrorCode::Conflict,
                "bus.node_without_forwarding:",
            ),
            (
                ReplError::Internal("boom".to_string()),
                ProtocolErrorCode::Internal,
                "bus.replication_internal_error:",
            ),
        ];
        for (err, expected_code, expected_prefix) in cases {
            let mapped = map_repl_error(err);
            assert_eq!(mapped.code, expected_code, "code for {expected_prefix}");
            assert!(
                mapped.message.starts_with(expected_prefix),
                "message '{}' must start with '{expected_prefix}'",
                mapped.message
            );
        }
    }

    #[test]
    fn a_transfer_row_keeps_the_reason_the_system_wrote() {
        for reason in [
            "rebalance",
            "post_upgrade_spread",
            "preferred_restore",
            "split_gather",
            "rollback",
        ] {
            assert_eq!(transfer_failover_reason(Some(reason)), reason);
        }
        for reason in [Some("manual"), Some("something-new"), Some(""), None] {
            assert_eq!(transfer_failover_reason(reason), "manual_transfer");
        }
    }

    #[test]
    fn a_node_that_is_down_or_not_asked_is_not_reported_as_an_older_build() {
        assert_eq!(forwarding_wire(NodeForwarding::Capable), "capable");
        assert_eq!(forwarding_wire(NodeForwarding::Lacking), "lacking");
        assert_eq!(forwarding_wire(NodeForwarding::Unknown), "unknown");
        assert_eq!(forwarding_wire(NodeForwarding::NotAMember), "unknown");
    }

    #[test]
    fn a_rebalance_that_is_already_running_reads_as_busy() {
        let mapped = map_leader_balance_error(LeaderBalanceError::Busy);
        assert_eq!(mapped.code, ProtocolErrorCode::Conflict);
        assert!(mapped.message.starts_with("bus.rebalance_busy:"));
    }

    /// plan-app-platform §7 W7: the two-tier split this test used to
    /// verify (`bus_dispatch` UserSession-only vs. `bus_dispatch_admin`
    /// Admin-only, mirror-image routing tables) no longer exists -
    /// `bus_dispatch_admin` and its separate site-Admin session tier are
    /// deleted (§4.2). Every `BusPayload` variant, including the two admin
    /// mutations, now routes through this ONE `bus_dispatch` and is gated
    /// inside its own handler body (`gate_admin`). Rewritten (not deleted)
    /// to keep covering what is still a real regression risk: that
    /// `ReplicaListRequest`/`ReassignRequest`/`LeaderTransferRequest` are
    /// each wired to their correct handler in `bus_dispatch`'s match table
    /// - exercised through the real wire path (`MessageBody::BusBody` +
    /// `BusEnvelope`), which the direct `_v1` fn calls elsewhere in this
    /// module do not cover.
    #[tokio::test]
    async fn replica_variants_route_through_bus_dispatch() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-router-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db.clone(), org.clone());
        let instance_id = fixture_instance_id().as_str().to_string();

        let envelope = |payload: BusPayload| {
            MessageBody::BusBody(tentaflow_protocol::BusEnvelope {
                instance_id: instance_id.clone(),
                payload,
            })
        };

        let replica_list_req = envelope(BusPayload::ReplicaListRequest { topic: None });
        let reassign_req = envelope(BusPayload::ReassignRequest {
            topic: "does.not.exist".to_string(),
            partition: None,
            replicas: vec!["n1".to_string()],
        });
        let transfer_req = envelope(BusPayload::LeaderTransferRequest {
            topic: "does.not.exist".to_string(),
            partition: 0,
            target_node_id: "n1".to_string(),
        });

        assert!(bus_dispatch(&replica_list_req, &ctx).await.is_ok());
        let err = bus_dispatch(&reassign_req, &ctx).await.unwrap_err();
        assert!(
            err.message.contains("bus.topic_not_found"),
            "must reach replica_reassign_v1 (gate_admin passes, a DOMAIN error follows): {}",
            err.message
        );
        let err = bus_dispatch(&transfer_req, &ctx).await.unwrap_err();
        assert!(
            err.message.contains("bus.topic_not_found"),
            "must reach leader_transfer_v1 (gate_admin passes, a DOMAIN error follows): {}",
            err.message
        );
    }

    /// Full lifecycle in ONE test, in a fixed order, deliberately: `bus::
    /// global()` is a process-wide singleton (`bus_fixture`'s own doc) and
    /// `BusService::set_replication` has no unset - installing a
    /// coordinator is a one-way door for the rest of this test binary's
    /// process. Every assertion that depends on NO coordinator being
    /// installed (the RF=1 fallback, `bus.replication_disabled`) MUST run
    /// before `svc.set_replication` is ever called, so it cannot race
    /// against a different test doing the same thing in the other order.
    #[tokio::test]
    async fn replica_dispatch_rf1_fallback_then_coordinator_path() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-repl-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db.clone(), org.clone());
        let topic_name = format!("lab.{}", uuid::Uuid::new_v4().simple());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                partitions: Some(3),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        // ---- 1. No coordinator installed: honest RF=1 snapshot. ----
        let resp = replica_list_v1(
            &ctx,
            fixture_instance_id().as_str(),
            Some(topic_name.clone()),
        )
        .await
        .expect("replica list (rf1)");
        let (nodes, partitions, failovers) = match resp {
            BusPayload::ReplicaListResponse {
                nodes,
                partitions,
                failovers,
            } => (nodes, partitions, failovers),
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(nodes.len(), 1, "RF=1: this node only");
        assert!(nodes[0].is_local);
        assert_eq!(nodes[0].node_id, "test-node");
        assert_eq!(nodes[0].leader_count, 3);
        assert_eq!(nodes[0].isr_count, 3);
        assert_eq!(nodes[0].follower_count, 0);
        assert_eq!(partitions.len(), 3, "one row per partition");
        for (i, p) in partitions.iter().enumerate() {
            assert_eq!(p.partition, i as u32);
            assert_eq!(p.leader_node_id.as_deref(), Some("test-node"));
            assert_eq!(p.leader_epoch, 0);
            assert_eq!(p.replicas, vec!["test-node".to_string()]);
            assert_eq!(p.isr, vec!["test-node".to_string()]);
            assert!(p.lagging.is_empty());
            assert!(p.unavailable_reason.is_none());
        }
        assert!(
            failovers.is_empty(),
            "no bus.leader.failover audit rows exist for this fresh topic"
        );

        // ---- 2. No coordinator: admin mutations refuse cleanly. ----
        let err = match replica_reassign_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec!["n1".to_string()],
        )
        .await
        {
            Ok(_) => panic!("reassign must fail with no coordinator installed"),
            Err(e) => e,
        };
        assert!(err.message.starts_with("bus.replication_disabled:"));
        assert_eq!(err.code, ProtocolErrorCode::NotAvailable);

        let err = match leader_transfer_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            0,
            "n1".to_string(),
        )
        .await
        {
            Ok(_) => panic!("leader transfer must fail with no coordinator installed"),
            Err(e) => e,
        };
        assert!(err.message.starts_with("bus.replication_disabled:"));

        // ---- 3. Input validation, independent of coordinator presence. ----
        let err = replica_reassign_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            None,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(err.message.starts_with("bus.invalid_argument:"));

        let err = leader_transfer_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            0,
            String::new(),
        )
        .await
        .unwrap_err();
        assert!(err.message.starts_with("bus.invalid_argument:"));

        let missing_topic = format!("lab.missing.{}", uuid::Uuid::new_v4().simple());
        let err = replica_reassign_v1(
            &ctx,
            fixture_instance_id().as_str(),
            missing_topic.clone(),
            None,
            vec!["n1".to_string()],
        )
        .await
        .unwrap_err();
        assert!(err.message.contains("bus.topic_not_found"));
        let err = leader_transfer_v1(
            &ctx,
            fixture_instance_id().as_str(),
            missing_topic,
            0,
            "n1".to_string(),
        )
        .await
        .unwrap_err();
        assert!(err.message.contains("bus.topic_not_found"));

        // A second topic this caller is refused reading: the coordinator
        // reports its partition and its leadership history like any other,
        // and the answer must leave both out.
        let closed_topic = format!("closed.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            closed_topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("closed topic create");
        acl_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            closed_topic.clone(),
            "user".to_string(),
            user_id.clone(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("deny read on the closed topic");
        for name in [&topic_name, &closed_topic] {
            repository::log_audit(
                &db,
                None,
                None,
                BUS_FAILOVER_AUDIT_ACTION,
                Some(name),
                Some(&format!(
                    "instance_id={} org_id={org_id} partition=0 from_node=- from_epoch=0 \
                     to_epoch=1 duration_ms=40 reason=lease_expired",
                    fixture_instance_id().as_str()
                )),
                None,
                Some("node-d"),
            )
            .unwrap();
        }

        // ---- 4. Install the coordinator - every assertion from here on
        // depends on it, and nothing above this line may run again in this
        // process. ----
        let closed_partition = bus::PartitionReplicaInfo {
            topic: closed_topic.clone(),
            partition: 0,
            leader_node_id: Some("gcm-core-01".to_string()),
            leader_epoch: 1,
            replicas: vec!["gcm-core-01".to_string()],
            isr: vec!["gcm-core-01".to_string()],
            lagging: vec![],
            high_watermark: 9_000,
            log_end_offset: 9_000,
            unavailable_reason: None,
        };
        let fake_snapshot = bus::ReplicationSnapshot {
            nodes: vec![bus::ReplicaNodeInfo {
                node_id: "gcm-core-01".to_string(),
                label: "gcm-core-01".to_string(),
                environment: tentaflow_protocol::NodeEnvironment::Prod,
                is_local: true,
                reachable: true,
                last_heartbeat_ms_ago: Some(50),
                leader_count: 3,
                follower_count: 0,
                isr_count: 3,
            }],
            partitions: vec![
                bus::PartitionReplicaInfo {
                    topic: topic_name.clone(),
                    partition: 0,
                    leader_node_id: Some("gcm-core-01".to_string()),
                    leader_epoch: 5,
                    replicas: vec!["gcm-core-01".to_string(), "gczd-edge-02".to_string()],
                    isr: vec!["gcm-core-01".to_string()],
                    lagging: vec![bus::ReplicaLagInfo {
                        node_id: "gczd-edge-02".to_string(),
                        lag_bytes: 100,
                        lag_ms: 10,
                        reason: "lag 100 B > 64 MiB".to_string(),
                    }],
                    high_watermark: 42,
                    log_end_offset: 44,
                    unavailable_reason: None,
                },
                closed_partition,
            ],
            failovers: vec![],
        };
        rf1_replica_list_leaves_out_a_topic_the_caller_may_not_read(&db).await;
        let coordinator = std::sync::Arc::new(FakeCoordinator {
            role: std::sync::Mutex::new(bus::PartitionRole::Unavailable {
                reason: bus::UnavailableReason::NoAssignment,
            }),
            reassign_applied: 3,
            transfer_epoch: 7,
            snapshot_org: org_id.clone(),
            snapshot_topic: topic_name.clone(),
            snapshot: fake_snapshot,
        });
        let svc = bus::instance(&fixture_instance_id()).expect("bus service running");
        svc.set_replication(coordinator);

        let applied = match replica_reassign_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            Some(0),
            vec!["gcm-core-01".to_string()],
        )
        .await
        .expect("reassign via coordinator")
        {
            BusPayload::ReassignResponse { applied } => applied,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(applied, 3, "must be the coordinator's own return value");

        let leader_epoch = match leader_transfer_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            0,
            "gczd-edge-02".to_string(),
        )
        .await
        .expect("transfer via coordinator")
        {
            BusPayload::LeaderTransferResponse { leader_epoch } => leader_epoch,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(
            leader_epoch, 7,
            "must be the coordinator's own return value"
        );

        let (nodes, partitions, topic_failovers) = match replica_list_v1(
            &ctx,
            fixture_instance_id().as_str(),
            Some(topic_name.clone()),
        )
        .await
        .expect("replica list via coordinator")
        {
            BusPayload::ReplicaListResponse {
                nodes,
                partitions,
                failovers,
            } => (nodes, partitions, failovers),
            other => panic!("unexpected response: {other:?}"),
        };
        // The per-topic call carries no history: the screen reads it from
        // the instance-wide one, and polls this one for every topic.
        assert!(topic_failovers.is_empty());
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].node_id, "gcm-core-01");
        assert_eq!(nodes[0].environment, "prod");
        assert_eq!(partitions.len(), 1);
        assert_eq!(partitions[0].leader_epoch, 5);
        assert_eq!(partitions[0].high_watermark, 42);
        assert_eq!(partitions[0].lagging.len(), 1);
        assert_eq!(partitions[0].lagging[0].node_id, "gczd-edge-02");

        // A different (org, topic) the fake does not recognize falls back
        // to the coordinator's own EMPTY default, not RF=1 - confirms
        // `replica_list_v1` never re-derives an RF=1 answer once a
        // coordinator is installed, even for data it knows nothing about.
        let (other_nodes, other_partitions) =
            match replica_list_v1(&ctx, fixture_instance_id().as_str(), None)
                .await
                .expect("replica list, no topic filter")
            {
                BusPayload::ReplicaListResponse {
                    nodes, partitions, ..
                } => (nodes, partitions),
                other => panic!("unexpected response: {other:?}"),
            };
        assert!(other_nodes.is_empty());
        assert!(other_partitions.is_empty());

        // The instance-wide history keeps the readable topic's failover and
        // leaves out the one of the topic this caller may not read.
        let failovers = match replica_list_v1(&ctx, fixture_instance_id().as_str(), None)
            .await
            .expect("replica list, no topic filter")
        {
            BusPayload::ReplicaListResponse { failovers, .. } => failovers,
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(
            failovers.iter().any(|f| f.topic == topic_name),
            "{failovers:?}"
        );
        assert!(
            failovers.iter().all(|f| f.topic != closed_topic),
            "{failovers:?}"
        );

        // Asking for the refused topic itself is refused, as without a
        // coordinator.
        let refused = replica_list_v1(&ctx, fixture_instance_id().as_str(), Some(closed_topic))
            .await
            .expect_err("no read on the closed topic");
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    }

    // ---- SUM/tentabus/POLITYKI-POL-FORMATY.md (F0): field policy CRUD ----

    /// `FieldPolicyListRequest` needs no grant at all to be refused: a caller
    /// with nothing on the instance never reaches the topic check. (Readers
    /// and other topics' administrators: the tests below.)
    #[tokio::test]
    async fn field_policy_list_denied_without_bus_read_permission() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-no-perm-field-policy".to_string();
        let org_id = seed_bus_permissions(&db, &user_id, &[]);
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db, org);
        let err = field_policy_list_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "patients.updated".to_string(),
        )
        .await
        .expect_err("must be denied without any bus grant");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    // ---- SUM/tentabus/DECYZJE-2026-09-22.md, `topic-acl-actions` ----

    /// migration 168: `acl_set_v1` writes an action-scoped row, `acl_list_v1`
    /// echoes it back, and clearing that ONE action does not disturb a
    /// separately-set action for the same subject.
    #[tokio::test]
    async fn acl_set_is_action_scoped_and_clear_touches_only_that_action() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-acl-admin".to_string();
        let org_id = seed_membership(&db, &user_id, "org.admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        let instance = fixture_instance_id();
        let topic = "acl.actions.topic".to_string();
        topic_create_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");

        acl_set_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            "user".to_string(),
            "u-target".to_string(),
            "deny".to_string(),
            "write".to_string(),
        )
        .await
        .expect("set write deny");
        acl_set_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            "user".to_string(),
            "u-target".to_string(),
            "allow".to_string(),
            "read".to_string(),
        )
        .await
        .expect("set read allow");

        let entries = match acl_list_v1(&ctx, instance.as_str(), topic.clone())
            .await
            .expect("list")
        {
            BusPayload::AclListResponse { entries } => entries,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(entries.len(), 2, "one row per action: {entries:?}");
        assert!(entries.contains(&BusAclEntryWire {
            subject_type: "user".to_string(),
            subject_id: "u-target".to_string(),
            access_level: "deny".to_string(),
            action: "write".to_string(),
            subject_label: None,
            member_count: None,
        }));
        assert!(entries.contains(&BusAclEntryWire {
            subject_type: "user".to_string(),
            subject_id: "u-target".to_string(),
            access_level: "allow".to_string(),
            action: "read".to_string(),
            subject_label: None,
            member_count: None,
        }));

        // Clearing the `write` row must leave the `read` row untouched.
        acl_set_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            "user".to_string(),
            "u-target".to_string(),
            "clear".to_string(),
            "write".to_string(),
        )
        .await
        .expect("clear write");
        let entries = match acl_list_v1(&ctx, instance.as_str(), topic.clone())
            .await
            .expect("list after clear")
        {
            BusPayload::AclListResponse { entries } => entries,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(
            entries,
            vec![BusAclEntryWire {
                subject_type: "user".to_string(),
                subject_id: "u-target".to_string(),
                access_level: "allow".to_string(),
                action: "read".to_string(),
                subject_label: None,
                member_count: None,
            }],
            "clearing 'write' must not remove the separately-set 'read' row"
        );
    }

    /// Package K: an API key's topic entry is `read` or `write` for a
    /// general key - never `admin`, never `'*'`, never for a key that does
    /// not exist or acts as its user. Clearing stays possible for any row.
    #[tokio::test]
    async fn acl_set_holds_api_key_entries_to_read_or_write_for_a_general_key() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-acl-admin-keys".to_string();
        let org_id = seed_membership(&db, &user_id, "org.admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db.clone(), org);
        let instance = fixture_instance_id();
        let topic = format!("acl.keys.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        let key = |key_type: &str| {
            repository::create_api_key(
                &db,
                &format!("verifier-{}", uuid::Uuid::new_v4()),
                "sk-...abcdef",
                "LIS",
                key_type,
                (key_type == "user").then_some(user_id.as_str()),
                60,
            )
            .unwrap()
            .1
        };
        let general = key("general");
        let user_bound = key("user");
        let set = |subject_id: String, level: &str, action: &str| {
            acl_set_v1(
                &ctx,
                instance.as_str(),
                topic.clone(),
                "api_key".to_string(),
                subject_id,
                level.to_string(),
                action.to_string(),
            )
        };

        for action in ["admin", "*"] {
            let err = set(general.clone(), "allow", action)
                .await
                .expect_err("a key holds read or write only");
            assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{err:?}");
        }
        for subject in [user_bound.clone(), "no-such-key".to_string()] {
            let err = set(subject, "allow", "read")
                .await
                .expect_err("only a general key acts as itself");
            assert_eq!(err.code, ProtocolErrorCode::NotFound, "{err:?}");
        }
        set(general.clone(), "allow", "read").await.expect("read");
        set(general.clone(), "deny", "write")
            .await
            .expect("write deny");
        set(general.clone(), "clear", "*")
            .await
            .expect("clearing any action");
        set(user_bound, "clear", "read")
            .await
            .expect("clearing any key");

        let entries = match acl_list_v1(&ctx, instance.as_str(), topic.clone())
            .await
            .expect("list")
        {
            BusPayload::AclListResponse { entries } => entries,
            other => panic!("unexpected response: {other:?}"),
        };
        let mut actions: Vec<_> = entries
            .iter()
            .map(|e| (e.action.as_str(), e.access_level.as_str()))
            .collect();
        actions.sort();
        assert_eq!(actions, vec![("read", "allow"), ("write", "deny")]);
        assert!(entries
            .iter()
            .all(|e| e.subject_label.as_deref() == Some("LIS")));
    }

    #[tokio::test]
    async fn acl_set_rejects_an_invalid_action() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-acl-admin2".to_string();
        let org_id = seed_membership(&db, &user_id, "org.admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        let instance = fixture_instance_id();
        let err = acl_set_v1(
            &ctx,
            instance.as_str(),
            "acl.actions.topic2".to_string(),
            "user".to_string(),
            "u-target".to_string(),
            "deny".to_string(),
            "execute".to_string(),
        )
        .await
        .expect_err("an unknown action must be rejected");
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
    }

    /// An access entry cannot be written ahead of its topic: nothing would
    /// order it against the topic's creation on other nodes. Clearing one
    /// stays possible, so a leftover row can always be removed.
    #[tokio::test]
    async fn acl_set_refuses_a_topic_that_does_not_exist() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-acl-admin3".to_string();
        let org_id = seed_membership(&db, &user_id, "org.admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        let instance = fixture_instance_id();
        let topic = format!("jeszcze.nie.ma.{}", uuid::Uuid::new_v4().simple());
        let set = |level: &str| {
            acl_set_v1(
                &ctx,
                instance.as_str(),
                topic.clone(),
                "user".to_string(),
                "u-target".to_string(),
                level.to_string(),
                "read".to_string(),
            )
        };
        let err = set("deny").await.expect_err("no topic, no entry");
        assert!(err.message.contains("topic_not_found"), "{err:?}");
        set("clear").await.expect("clearing needs no topic");
        match acl_list_v1(&ctx, instance.as_str(), topic.clone())
            .await
            .expect("list")
        {
            BusPayload::AclListResponse { entries } => assert!(entries.is_empty()),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// The list names who is restricted from what, so a reader (instance
    /// `bus.read`, however many topics) is refused; only an administrator of
    /// the topic itself is answered, and a deny on another topic's admin
    /// right does not carry over.
    #[tokio::test]
    async fn field_policy_list_is_for_the_topic_administrator_only() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let reader_id = "u-reader-field-policy".to_string();
        let reader_org = seed_bus_permissions(&db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&reader_org, &reader_id, &[]));
        let err = field_policy_list_v1(&reader, instance.as_str(), "patients.updated".to_string())
            .await
            .expect_err("a reader must not list the rules");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        let admin_id = format!("u-fp-admin-{}", uuid::Uuid::new_v4());
        let admin_org = seed_membership(&db, &admin_id, "org_admin");
        let admin = handler_ctx(
            db.clone(),
            org_context(&admin_org, &admin_id, &["org.admin"]),
        );
        let (own, other) = ("fp.list.own".to_string(), "fp.list.other".to_string());
        for topic in [&own, &other] {
            topic_create_v1(
                &admin,
                instance.as_str(),
                topic.clone(),
                BusTopicOptionsWire::default(),
            )
            .await
            .expect("topic create");
        }
        field_policy_list_v1(&admin, instance.as_str(), own.clone())
            .await
            .expect("the topic's administrator is answered");
        acl_set_v1(
            &admin,
            instance.as_str(),
            other.clone(),
            "user".to_string(),
            admin_id.clone(),
            "deny".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("deny admin on the other topic");
        let err = field_policy_list_v1(&admin, instance.as_str(), other)
            .await
            .expect_err("administering one topic is not administering another");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
        field_policy_list_v1(&admin, instance.as_str(), own)
            .await
            .expect("the first topic is still listed");
    }

    /// `bus.bridge` is its own lock: the matrix grant AND the organisation
    /// Admin role, and `bus.admin` does not stand in for it.
    #[tokio::test]
    async fn gate_bridge_needs_the_bridge_permission_and_the_org_admin_role() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let both = format!("u-bridge-both-{}", uuid::Uuid::new_v4());
        let org = seed_bus_permissions(&db, &both, &["bus.bridge"]);
        let ctx = handler_ctx(db.clone(), org_context(&org, &both, &["org.admin"]));
        gate_bridge(&ctx, instance.as_str()).expect("matrix grant and org admin");

        let no_role = format!("u-bridge-norole-{}", uuid::Uuid::new_v4());
        let org = seed_bus_permissions(&db, &no_role, &["bus.bridge"]);
        let ctx = handler_ctx(db.clone(), org_context(&org, &no_role, &[]));
        let err = gate_bridge(&ctx, instance.as_str()).err().expect("no org.admin");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        let admin_only = format!("u-bridge-admin-{}", uuid::Uuid::new_v4());
        let org = seed_membership(&db, &admin_only, "org_admin");
        let ctx = handler_ctx(db, org_context(&org, &admin_only, &["org.admin"]));
        let err = gate_bridge(&ctx, instance.as_str()).err().expect("bus.admin is not bus.bridge");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
        gate_admin(&ctx, instance.as_str()).expect("bus.admin still administers the bus");
    }

    /// An instance installed before `bus.bridge` existed denies it (default
    /// deny needs no row); the catalog learns the permission when the
    /// instance is refreshed from the new manifest, and still denies.
    #[test]
    fn an_instance_from_before_bus_bridge_denies_it_and_gains_the_catalog_row() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let new_manifest = crate::addon::native_apps::hooks_for("tentabus")
            .expect("tentabus is a native app")
            .manifest;
        let cut = new_manifest
            .find("[[permission]]\nid = \"bus.bridge\"")
            .expect("the manifest declares bus.bridge");
        let old_manifest = &new_manifest[..cut];
        let parse = |src: &str| {
            let rewritten = crate::addon::lifecycle::rewrite_manifest_for_instance(
                src,
                "tentabus-00000009",
                "tentabus",
                &std::collections::BTreeMap::new(),
            )
            .expect("instance manifest");
            crate::addon::lifecycle::parse_manifest_toml(&rewritten).expect("manifest")
        };
        let (old, new) = (parse(old_manifest), parse(new_manifest));
        let declared = |m: &crate::addon::AddonManifest| {
            m.declared_permissions.iter().find(|p| p.id == "bus.bridge").cloned()
        };
        assert!(declared(&old).is_none());
        let bridge = declared(&new).expect("declared");
        assert_eq!((bridge.risk.as_str(), bridge.default_grant.as_str()), ("critical", "deny"));

        crate::addon::lifecycle::sync_manifest_metadata(&db, &old).unwrap();
        let ids = |db: &DbPool| -> Vec<String> {
            repository::list_permission_catalog(db, "tentabus-00000009")
                .unwrap()
                .into_iter()
                .map(|e| e.permission_id)
                .collect()
        };
        assert!(!ids(&db).contains(&"bus.bridge".to_string()));
        let checker = crate::addon::permissions::PermissionChecker::new(db.clone());
        repository::upsert_permission(&db, "tentabus-00000009", "user", "u-1", "bus.admin", "allow", None).unwrap();
        checker.refresh_addon("tentabus-00000009");
        assert!(!checker.check("tentabus-00000009", "u-1", "bus.bridge", None).is_granted());

        crate::addon::lifecycle::sync_manifest_metadata(&db, &new).unwrap();
        crate::addon::lifecycle::seed_permission_defaults(&db, &new).unwrap();
        assert!(ids(&db).contains(&"bus.bridge".to_string()));
        checker.refresh_addon("tentabus-00000009");
        assert!(!checker.check("tentabus-00000009", "u-1", "bus.bridge", None).is_granted());
        repository::upsert_permission(&db, "tentabus-00000009", "user", "u-1", "bus.bridge", "allow", None).unwrap();
        checker.refresh_addon("tentabus-00000009");
        assert!(checker.check("tentabus-00000009", "u-1", "bus.bridge", None).is_granted());
    }

    /// An instance administrator who is not an organisation administrator
    /// has no `can_admin` on the dashboard either, and gets no list.
    #[tokio::test]
    async fn field_policy_list_needs_the_organisation_administrator_too() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-fp-matrix-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let ctx = handler_ctx(db, org_context(&org_id, &user_id, &[]));
        let err = field_policy_list_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "patients.updated".to_string(),
        )
        .await
        .expect_err("matrix admin without org.admin");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    /// An operator whose own admin right on the topic is denied by the
    /// topic's ACL has the instance tier and the organisation role, and still
    /// neither lists, writes, deletes, previews nor derives from the topic's
    /// rules, nor grants, denies or clears access on it - the one check
    /// (`require_topic_admin`) stands behind all of them. Only a site
    /// administrator may still clear (see the tests below).
    #[tokio::test]
    async fn rules_and_access_changes_need_admin_on_that_topic() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let admin_id = format!("u-topic-deny-{}", uuid::Uuid::new_v4());
        let admin_org = seed_membership(&db, &admin_id, "org_admin");
        let admin = operator_ctx(
            db.clone(),
            org_context(&admin_org, &admin_id, &["org.admin"]),
        );
        let topic = format!("deny.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &admin,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        field_policy_set_v1(
            &admin,
            instance.as_str(),
            topic.clone(),
            "any".to_string(),
            "*".to_string(),
            "read".to_string(),
            vec!["a".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect("a rule while still the topic's administrator");
        acl_set_v1(
            &admin,
            instance.as_str(),
            topic.clone(),
            "user".to_string(),
            admin_id.clone(),
            "deny".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("deny admin on the topic");

        let denied = |what: &str, r: Result<BusPayload, ProtocolError>| {
            let err = r.expect_err(what);
            assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{what}: {err:?}");
        };
        denied(
            "list",
            field_policy_list_v1(&admin, instance.as_str(), topic.clone()).await,
        );
        denied(
            "set",
            field_policy_set_v1(
                &admin,
                instance.as_str(),
                topic.clone(),
                "any".to_string(),
                "*".to_string(),
                "write".to_string(),
                vec!["a".to_string()],
                vec![],
                Some(vec![]),
                Some(vec![]),
                None,
                false,
            )
            .await,
        );
        denied(
            "delete",
            field_policy_delete_v1(
                &admin,
                instance.as_str(),
                topic.clone(),
                "any".to_string(),
                "*".to_string(),
                "read".to_string(),
                None,
            )
            .await,
        );
        denied(
            "preview",
            field_policy_preview_v1(
                &admin,
                instance.as_str(),
                topic.clone(),
                0,
                0,
                "any".to_string(),
                "*".to_string(),
            )
            .await,
        );
        denied(
            "derived schema",
            schema_derived_get_v1(
                &admin,
                instance.as_str(),
                "whatever".to_string(),
                None,
                topic.clone(),
                "any".to_string(),
                "*".to_string(),
                "read".to_string(),
            )
            .await,
        );
        denied(
            "acl grant",
            acl_set_v1(
                &admin,
                instance.as_str(),
                topic.clone(),
                "user".to_string(),
                "someone".to_string(),
                "allow".to_string(),
                "read".to_string(),
            )
            .await,
        );

        denied(
            "acl clear of its own deny",
            acl_set_v1(
                &admin,
                instance.as_str(),
                topic.clone(),
                "user".to_string(),
                admin_id.clone(),
                "clear".to_string(),
                "admin".to_string(),
            )
            .await,
        );

        let site_admin = handler_ctx(
            db.clone(),
            org_context(&admin_org, &admin_id, &["org.admin"]),
        );
        acl_set_v1(
            &site_admin,
            instance.as_str(),
            topic.clone(),
            "user".to_string(),
            admin_id.clone(),
            "clear".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("a site administrator may always clear");
        field_policy_delete_v1(
            &admin,
            instance.as_str(),
            topic,
            "any".to_string(),
            "*".to_string(),
            "read".to_string(),
            None,
        )
        .await
        .expect("with the deny gone the topic's rules are the administrator's again");
    }

    /// A deny is lifted by the topic's administrators and by a site
    /// administrator, not by any operator who holds only the instance tier:
    /// not another subject's read deny, and not the operator's own admin
    /// deny.
    #[tokio::test]
    async fn clearing_an_access_entry_needs_admin_on_that_topic() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let operator_id = format!("u-clear-op-{}", uuid::Uuid::new_v4());
        let org = seed_membership(&db, &operator_id, "org_admin");
        let operator = operator_ctx(db.clone(), org_context(&org, &operator_id, &["org.admin"]));
        let topic = format!("clear.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &operator,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        async fn acl(
            ctx: &HandlerContext,
            topic: &str,
            subject: &str,
            level: &str,
            action: &str,
        ) -> Result<BusPayload, ProtocolError> {
            acl_set_v1(
                ctx,
                fixture_instance_id().as_str(),
                topic.to_string(),
                "user".to_string(),
                subject.to_string(),
                level.to_string(),
                action.to_string(),
            )
            .await
        }
        async fn remaining(ctx: &HandlerContext, topic: &str) -> usize {
            match acl_list_v1(ctx, fixture_instance_id().as_str(), topic.to_string())
                .await
                .expect("list")
            {
                BusPayload::AclListResponse { entries } => entries.len(),
                other => panic!("unexpected response: {other:?}"),
            }
        }
        acl(&operator, &topic, "u-patient-reader", "deny", "read")
            .await
            .expect("the topic's administrator denies a reader");
        acl(&operator, &topic, &operator_id, "deny", "admin")
            .await
            .expect("and is then denied administration itself");

        for (subject, action) in [
            ("u-patient-reader", "read"),
            (operator_id.as_str(), "admin"),
        ] {
            let err = acl(&operator, &topic, subject, "clear", action)
                .await
                .expect_err("an operator who no longer administers the topic cannot clear");
            assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{err:?}");
        }
        assert_eq!(remaining(&operator, &topic).await, 2, "nothing was cleared");

        let site_admin = handler_ctx(db, org_context(&org, &operator_id, &["org.admin"]));
        // The IAM permission path would skip the topic-admin check and the
        // bus audit row, so it refuses topic entries even for a site admin.
        let iam_clear = MessageBody::IamBody(tentaflow_protocol::IamPayload::ReqClearPermission {
            resource_type: "topic".to_string(),
            resource_id: crate::services::bus_authorizer::topic_acl_resource_id(
                instance.as_str(),
                &org,
                &topic,
            ),
            subject_type: "user".to_string(),
            subject_id: "u-patient-reader".to_string(),
        });
        let err = crate::dispatch::handlers::iam_dispatch(&iam_clear, &site_admin)
            .expect_err("topic entries are cleared in TentaBus only");
        assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{err:?}");
        assert_eq!(
            remaining(&operator, &topic).await,
            2,
            "the IAM path cleared nothing"
        );
        for (subject, action) in [
            ("u-patient-reader", "read"),
            (operator_id.as_str(), "admin"),
        ] {
            acl(&site_admin, &topic, subject, "clear", action)
                .await
                .expect("a site administrator may always clear");
        }
        assert_eq!(remaining(&operator, &topic).await, 0);
    }

    /// The projection a rule gives a schema, and the fact that a rule exists
    /// for a subject, are the topic administrator's to see: a reader of the
    /// instance is refused whatever subject, version or topic it names.
    #[tokio::test]
    async fn schema_derived_get_is_for_the_topic_administrator_only() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let admin_id = format!("u-derived-admin-{}", uuid::Uuid::new_v4());
        let admin_org = seed_membership(&db, &admin_id, "org_admin");
        let admin = handler_ctx(
            db.clone(),
            org_context(&admin_org, &admin_id, &["org.admin"]),
        );
        let subject = format!("derived.{}", uuid::Uuid::new_v4().simple());
        let topic = format!("derived.{}", uuid::Uuid::new_v4().simple());
        schema_register_v1(
            &admin,
            instance.as_str(),
            subject.clone(),
            "json_schema".to_string(),
            r#"{"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}}}"#
                .to_string(),
            None,
        )
        .await
        .expect("register");
        topic_create_v1(
            &admin,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        field_policy_set_v1(
            &admin,
            instance.as_str(),
            topic.clone(),
            "any".to_string(),
            "*".to_string(),
            "read".to_string(),
            vec!["a".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect("rule");

        let derive = |ctx: HandlerContext| {
            let (subject, topic) = (subject.clone(), topic.clone());
            async move {
                schema_derived_get_v1(
                    &ctx,
                    fixture_instance_id().as_str(),
                    subject,
                    None,
                    topic,
                    "any".to_string(),
                    "*".to_string(),
                    "read".to_string(),
                )
                .await
            }
        };
        let reader_id = "u-derived-reader".to_string();
        let reader_org = seed_bus_permissions(&db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&reader_org, &reader_id, &[]));
        let err = derive(reader).await.expect_err("a reader must not derive");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        match derive(admin)
            .await
            .expect("the topic's administrator derives")
        {
            BusPayload::SchemaDerivedGetResponse { schema_text } => {
                assert!(
                    schema_text.contains("\"a\"") && !schema_text.contains("\"b\""),
                    "{schema_text}"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// A rule is written only against what the writer last saw: an add
    /// against "no such rule", a change against its `updated_at_ms`. The
    /// check is the server's, in the write's own transaction, so a second
    /// administrator's save cannot be overwritten however the first one's
    /// window got there; a request that names neither still writes (older
    /// clients), and naming both is refused.
    #[tokio::test]
    async fn field_policy_set_is_compare_and_set() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let admin_id = format!("u-cas-admin-{}", uuid::Uuid::new_v4());
        let admin_org = seed_membership(&db, &admin_id, "org_admin");
        let ctx = handler_ctx(db, org_context(&admin_org, &admin_id, &["org.admin"]));
        let topic = format!("cas.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        let set = |fields: &[&str], expected: Option<i64>, absent: bool| {
            let (ctx, topic) = (&ctx, topic.clone());
            let fields: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
            async move {
                field_policy_set_v1(
                    ctx,
                    fixture_instance_id().as_str(),
                    topic,
                    "any".to_string(),
                    "*".to_string(),
                    "read".to_string(),
                    fields,
                    vec![],
                    Some(vec![]),
                    Some(vec![]),
                    expected,
                    absent,
                )
                .await
            }
        };
        let stamp = || async {
            match field_policy_list_v1(&ctx, instance.as_str(), topic.clone())
                .await
                .expect("list")
            {
                BusPayload::FieldPolicyListResponse { policies } => policies
                    .first()
                    .map(|p| (p.updated_at_ms, p.fields.clone())),
                other => panic!("unexpected response: {other:?}"),
            }
        };
        let changed = |r: Result<BusPayload, ProtocolError>| {
            let err = r.expect_err("must be refused as changed");
            assert_eq!(err.code, ProtocolErrorCode::Conflict, "{err:?}");
            assert!(
                err.message.starts_with("bus.field_policy_changed"),
                "{err:?}"
            );
        };

        // A change of a rule nobody stored is a change of a rule that vanished.
        changed(set(&["a"], Some(1), false).await);
        assert_eq!(stamp().await, None, "nothing was written");

        set(&["a"], None, true)
            .await
            .expect("an add against no rule");
        let (first, _) = stamp().await.expect("stored");
        changed(set(&["z"], None, true).await);
        assert_eq!(
            stamp().await.map(|s| s.1),
            Some(vec!["a".to_string()]),
            "the add that lost wrote nothing"
        );

        set(&["a", "b"], Some(first), false)
            .await
            .expect("a change of the rule as listed");
        let (second, fields) = stamp().await.expect("stored");
        assert_eq!(fields, vec!["a".to_string(), "b".to_string()]);
        assert!(second > first, "a replacing write always moves the stamp");

        // The window that listed the rule before that change loses.
        changed(set(&["c"], Some(first), false).await);
        assert_eq!(
            stamp().await.map(|s| s.1),
            Some(vec!["a".to_string(), "b".to_string()])
        );

        let both = set(&["a"], Some(second), true)
            .await
            .expect_err("both is not a request");
        assert_eq!(both.code, ProtocolErrorCode::BadRequest);

        set(&["only"], None, false)
            .await
            .expect("older clients write unconditionally");
        assert_eq!(stamp().await.map(|s| s.1), Some(vec!["only".to_string()]));
    }

    /// A delete is made against what the administrator last saw: a window
    /// that listed the rule before someone changed it, or after someone
    /// removed it, is refused as changed and removes nothing; a request that
    /// names no stamp (older clients) still deletes.
    #[tokio::test]
    async fn field_policy_delete_is_compare_and_set() {
        let (_guard, db) = bus_fixture();
        let instance = fixture_instance_id();
        let admin_id = format!("u-del-cas-{}", uuid::Uuid::new_v4());
        let admin_org = seed_membership(&db, &admin_id, "org_admin");
        let ctx = handler_ctx(db, org_context(&admin_org, &admin_id, &["org.admin"]));
        let topic = format!("delcas.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            instance.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        let set = |fields: &[&str], expected: Option<i64>| {
            let (ctx, topic) = (&ctx, topic.clone());
            let fields: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
            async move {
                field_policy_set_v1(
                    ctx,
                    fixture_instance_id().as_str(),
                    topic,
                    "any".to_string(),
                    "*".to_string(),
                    "read".to_string(),
                    fields,
                    vec![],
                    Some(vec![]),
                    Some(vec![]),
                    expected,
                    expected.is_none(),
                )
                .await
            }
        };
        let stamp = || async {
            match field_policy_list_v1(&ctx, instance.as_str(), topic.clone())
                .await
                .expect("list")
            {
                BusPayload::FieldPolicyListResponse { policies } => {
                    policies.first().map(|p| p.updated_at_ms)
                }
                other => panic!("unexpected response: {other:?}"),
            }
        };
        let delete = |expected: Option<i64>| {
            let (ctx, topic) = (&ctx, topic.clone());
            async move {
                field_policy_delete_v1(
                    ctx,
                    fixture_instance_id().as_str(),
                    topic,
                    "any".to_string(),
                    "*".to_string(),
                    "read".to_string(),
                    expected,
                )
                .await
            }
        };
        let changed = |r: Result<BusPayload, ProtocolError>| {
            let err = r.expect_err("must be refused as changed");
            assert_eq!(err.code, ProtocolErrorCode::Conflict, "{err:?}");
            assert!(
                err.message.starts_with("bus.field_policy_changed"),
                "{err:?}"
            );
        };

        set(&["a"], None).await.expect("add");
        let first = stamp().await.expect("stored");
        set(&["a", "b"], Some(first))
            .await
            .expect("a second administrator's change");
        let second = stamp().await.expect("stored");

        changed(delete(Some(first)).await);
        assert_eq!(
            stamp().await,
            Some(second),
            "the stale delete removed nothing"
        );

        delete(Some(second))
            .await
            .expect("a delete of the rule as listed");
        assert_eq!(stamp().await, None);

        changed(delete(Some(second)).await);
        set(&["c"], None).await.expect("re-add");
        delete(None)
            .await
            .expect("older clients delete unconditionally");
        assert_eq!(stamp().await, None);
    }

    #[tokio::test]
    async fn field_policy_set_list_delete_round_trip() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("patients.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create must succeed for an org_admin");

        let set = field_policy_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            "any".to_string(),
            "*".to_string(),
            "write".to_string(),
            vec!["patient_id".to_string(), "status".to_string()],
            vec!["patient_id".to_string()],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect("field policy set must succeed");
        assert!(matches!(set, BusPayload::FieldPolicySetResponse));

        let listed = field_policy_list_v1(&ctx, fixture_instance_id().as_str(), topic_name.clone())
            .await
            .expect("field policy list must succeed");
        let policies = match listed {
            BusPayload::FieldPolicyListResponse { policies } => policies,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(policies.len(), 1);
        assert_eq!(policies[0].subject_type, "any");
        assert_eq!(policies[0].subject_id, "*");
        assert_eq!(policies[0].direction, "write");
        assert_eq!(
            policies[0].fields,
            vec!["patient_id".to_string(), "status".to_string()]
        );
        assert_eq!(policies[0].required_fields, vec!["patient_id".to_string()]);

        let deleted = field_policy_delete_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            "any".to_string(),
            "*".to_string(),
            "write".to_string(),
            None,
        )
        .await
        .expect("field policy delete must succeed");
        assert!(matches!(deleted, BusPayload::FieldPolicyDeleteResponse));

        let listed_after_delete =
            field_policy_list_v1(&ctx, fixture_instance_id().as_str(), topic_name.clone())
                .await
                .expect("field policy list must succeed");
        match listed_after_delete {
            BusPayload::FieldPolicyListResponse { policies } => {
                assert!(
                    policies.is_empty(),
                    "deleted policy must no longer be listed"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn field_policy_set_rejects_invalid_direction() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let topic_name = format!("patients.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create must succeed for an org_admin");

        let err = field_policy_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            "any".to_string(),
            "*".to_string(),
            "sideways".to_string(),
            vec!["patient_id".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect_err("invalid direction must be rejected");
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
    }

    #[tokio::test]
    async fn field_policy_set_rejects_unknown_topic() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org.clone());

        let err = field_policy_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "no.such.topic".to_string(),
            "any".to_string(),
            "*".to_string(),
            "write".to_string(),
            vec!["patient_id".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect_err("field policy on a nonexistent topic must be rejected");
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
    }

    // ---- SUM/tentabus/PLAN-F3.md (F3): schema registry CRUD ----

    /// plan-app-platform §4.3: `SchemaSubjectListRequest` is `gate_read`,
    /// not `gate_admin` - same rationale/shape as `field_policy_list_
    /// denied_without_bus_read_permission` above: the ASSERTION changes
    /// (not just the setup) because the plan moves the boundary itself, a
    /// caller with only `bus.read` now succeeds
    /// (`schema_subject_list_a_read_only_caller_is_allowed` below).
    #[tokio::test]
    async fn schema_subject_list_denied_without_bus_read_permission() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-no-perm-schema-subject".to_string();
        let org_id = seed_bus_permissions(&db, &user_id, &[]);
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db, org);
        let err = schema_subject_list_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect_err("must be denied without any bus grant");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    #[tokio::test]
    async fn schema_subject_list_a_read_only_caller_is_allowed() {
        let (_guard, db) = bus_fixture();
        let user_id = "u-read-only-schema-subject".to_string();
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.read"]);
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db, org);
        schema_subject_list_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("bus.read alone must be enough to list schema subjects");
    }

    #[tokio::test]
    async fn schema_register_get_delete_round_trip() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let subject = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());
        let schema_text = r#"{"type":"object","properties":{"id":{"type":"string"}}}"#.to_string();

        let registered = schema_register_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            "json_schema".to_string(),
            schema_text.clone(),
            None,
        )
        .await
        .expect("register must succeed");
        let (version, schema_ref_id, deduplicated) = match registered {
            BusPayload::SchemaRegisterResponse {
                version,
                schema_ref_id,
                deduplicated,
                ..
            } => (version, schema_ref_id, deduplicated),
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(version, 1);
        assert!(!deduplicated);
        assert_ne!(
            schema_ref_id, 0,
            "schema_ref_id must never be 0 (reserved = no schema)"
        );

        let got = schema_get_v1(&ctx, fixture_instance_id().as_str(), subject.clone(), None)
            .await
            .expect("get latest must succeed");
        match got {
            BusPayload::SchemaGetResponse {
                schema,
                schema_text: text,
            } => {
                assert_eq!(schema.version, 1);
                assert_eq!(text, schema_text);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let listed = schema_version_list_v1(&ctx, fixture_instance_id().as_str(), subject.clone())
            .await
            .expect("version list must succeed");
        match listed {
            BusPayload::SchemaVersionListResponse { versions } => {
                assert_eq!(versions.len(), 1);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let deleted = schema_delete_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            None,
            false,
        )
        .await
        .expect("delete must succeed");
        match deleted {
            BusPayload::SchemaDeleteResponse {
                removed_versions,
                deprecated,
            } => {
                assert_eq!(removed_versions, vec![1]);
                assert!(!deprecated);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Deleting the ONLY version removes the subject row itself, not
        // just the version - there is no "subject with zero versions"
        // state (`SubjectInfo::latest_version` is only ever `Some`).
        let err = schema_version_list_v1(&ctx, fixture_instance_id().as_str(), subject.clone())
            .await
            .expect_err("a fully deleted subject must no longer be listed");
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
    }

    #[tokio::test]
    async fn schema_register_refuses_a_hidden_character_in_every_kind() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        for kind in schema_registry::SchemaType::ALL {
            let err = schema_register_v1(
                &ctx,
                fixture_instance_id().as_str(),
                format!("hidden.{}", uuid::Uuid::new_v4().simple()),
                kind.as_str().to_string(),
                "{\"description\": \"a\u{202E}b\"}".to_string(),
                None,
            )
            .await
            .expect_err("a hidden character must be refused");
            assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{}", kind.as_str());
            assert!(
                err.message.contains(
                    "the schema contains an invisible or direction-controlling character \
                     U+202E (RIGHT-TO-LEFT OVERRIDE) at line 1, column 19"
                ),
                "{}: {}",
                kind.as_str(),
                err.message
            );
        }
    }

    #[tokio::test]
    async fn schema_register_names_every_refused_place_in_one_answer() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        let err = schema_register_v1(
            &ctx,
            fixture_instance_id().as_str(),
            format!("hidden.{}", uuid::Uuid::new_v4().simple()),
            "json_schema".to_string(),
            "{\"description\": \"a\u{202E}b\\u200Bc\"}".to_string(),
            None,
        )
        .await
        .expect_err("a hidden character must be refused");
        assert!(
            err.message.contains(
                "U+202E (RIGHT-TO-LEFT OVERRIDE) at line 1, column 19; \
                 U+200B (ZERO WIDTH SPACE) at line 1, column 21 (written as an escape sequence)"
            ),
            "{}",
            err.message
        );
    }

    #[tokio::test]
    async fn schema_register_identical_text_is_deduplicated() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let subject = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());
        let schema_text = r#"{"type":"object"}"#.to_string();

        schema_register_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            "json_schema".to_string(),
            schema_text.clone(),
            None,
        )
        .await
        .expect("first register must succeed");

        let second = schema_register_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            "json_schema".to_string(),
            schema_text,
            None,
        )
        .await
        .expect("second register with identical text must succeed");
        match second {
            BusPayload::SchemaRegisterResponse {
                version,
                deduplicated,
                ..
            } => {
                assert_eq!(version, 1, "identical content must not mint a new version");
                assert!(deduplicated);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn schema_delete_is_rejected_while_a_topic_binds_the_subject() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let subject = format!("orders.{}", uuid::Uuid::new_v4().simple());
        let topic_name = format!("orders.evt.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        schema_register_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            "json_schema".to_string(),
            r#"{"type":"object"}"#.to_string(),
            None,
        )
        .await
        .expect("register must succeed");

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                schema_id: Some(subject.clone()),
                ..Default::default()
            },
        )
        .await
        .expect("topic bound to the registered subject must be created");

        let err = schema_delete_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            None,
            false,
        )
        .await
        .expect_err("delete must be rejected while a topic still binds the subject");
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
        assert!(
            err.message.contains(&topic_name),
            "error must name the referencing topic: {}",
            err.message
        );

        topic_update_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire {
                schema_id: Some(String::new()),
                ..Default::default()
            },
        )
        .await
        .expect("unbinding the schema from the topic must succeed");

        schema_delete_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            None,
            false,
        )
        .await
        .expect("delete must succeed once no topic references the subject");
    }

    #[tokio::test]
    async fn schema_derived_get_returns_the_projection_for_a_stored_read_policy() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-admin-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let subject = format!("patients.{}", uuid::Uuid::new_v4().simple());
        let topic_name = format!("patients.{}", uuid::Uuid::new_v4().simple());
        let ctx = handler_ctx(db, org.clone());

        topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create must succeed for an org_admin");

        field_policy_set_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic_name.clone(),
            "any".to_string(),
            "*".to_string(),
            "read".to_string(),
            vec!["patient_id".to_string(), "status".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect("field policy set must succeed");

        let schema_text = r#"{"type":"object","properties":{"patient_id":{"type":"string"},"status":{"type":"string"},"ssn":{"type":"string"}}}"#.to_string();
        schema_register_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            "json_schema".to_string(),
            schema_text,
            None,
        )
        .await
        .expect("register must succeed");

        let derived = schema_derived_get_v1(
            &ctx,
            fixture_instance_id().as_str(),
            subject.clone(),
            None,
            topic_name.clone(),
            "any".to_string(),
            "*".to_string(),
            "read".to_string(),
        )
        .await
        .expect("derived get must succeed");
        let derived_text = match derived {
            BusPayload::SchemaDerivedGetResponse { schema_text } => schema_text,
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(derived_text.contains("patient_id"));
        assert!(derived_text.contains("status"));
        assert!(
            !derived_text.contains("ssn"),
            "a field outside the read policy's allow-list must not survive derivation: {derived_text}"
        );
        assert!(
            derived_text.contains("\"additionalProperties\":false"),
            "derivation must force additionalProperties:false: {derived_text}"
        );
    }

    // =========================================================================
    // plan-app-platform §7 W7: the double-lock (`gate_admin`) and per-
    // instance isolation (`gate`) this rewrite introduced.
    // =========================================================================

    /// Half of the double lock is not the double lock: a matrix `bus.admin`
    /// grant WITHOUT the org Admin role must still be denied.
    #[tokio::test]
    async fn admin_variant_denied_without_org_admin_role_even_with_bus_admin_grant() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-matrix-only-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.admin"]);
        // No "org.admin" among `perms` - the org-role half of the lock.
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db, org);
        let err = topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "orders.matrix-only".to_string(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect_err("bus.admin in the matrix alone must not be enough");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    /// The other half: the org Admin role WITHOUT a matrix `bus.admin`
    /// grant must also be denied - the role cannot be delegated, but it
    /// alone is not authority over any one instance either.
    #[tokio::test]
    async fn admin_variant_denied_with_org_admin_role_but_no_bus_admin_grant() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-role-only-{}", uuid::Uuid::new_v4());
        // No matrix grant at all for this user on the fixture instance.
        let org_id = seed_bus_permissions(&db, &user_id, &[]);
        let org = org_context(&org_id, &user_id, &["org.admin"]);
        let ctx = handler_ctx(db, org);
        let err = topic_create_v1(
            &ctx,
            fixture_instance_id().as_str(),
            "orders.role-only".to_string(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect_err("org.admin alone, without the matrix grant, must not be enough");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    }

    /// A grant on one instance must not carry over to a second, unrelated
    /// instance of the same package - the whole point of naming the
    /// instance on the wire (§3.1) instead of resolving a process-global
    /// default. No live `bus::init_instance` for instance B: the denial
    /// this test exercises happens entirely inside `app_gate::
    /// require_instance_permission`, before `gate` ever tries to resolve a
    /// running engine, so a second live `BusService` is not needed -
    /// starting one would permanently break `bus::global()`'s "exactly one
    /// running instance" assumption for the rest of this test binary (see
    /// `bus_fixture`'s own doc).
    #[tokio::test]
    async fn read_variant_on_instance_b_denied_when_granted_only_on_a() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-cross-instance-{}", uuid::Uuid::new_v4());
        // Granted on the fixture's instance (A) only.
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.read"]);
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db.clone(), org);

        let state = test_state(&db);
        let instance_b = app_gate::test_support::install_app_instance(
            &state,
            bus::instance::BusInstanceId::PACKAGE_ID,
            "0000000b",
            &[],
        );

        let err = topic_list_v1(&ctx, &instance_b)
            .await
            .expect_err("bus.read on instance A must not carry over to instance B");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        // Sanity: the SAME session still succeeds against the instance it
        // actually has the grant on.
        topic_list_v1(&ctx, fixture_instance_id().as_str())
            .await
            .expect("bus.read on instance A must still work");
    }

    /// A disabled instance rejects even a caller with a real matrix grant -
    /// `gate`'s instance-existence/enabled check runs before the
    /// permission check.
    #[tokio::test]
    async fn request_for_a_disabled_instance_is_app_unavailable() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-disabled-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.read"]);
        let org = org_context(&org_id, &user_id, &[]);
        let ctx = handler_ctx(db.clone(), org);

        crate::db::repository::set_addon_enabled(&db, fixture_instance_id().as_str(), false)
            .expect("disable the fixture instance");
        let err = topic_list_v1(&ctx, fixture_instance_id().as_str()).await;
        // Restore FIRST, before asserting - `fixture_instance_id()` is the
        // shared, process-wide `bus::global()` singleton's row; every OTHER
        // test in this module needs it ENABLED, and `bus_fixture`'s
        // `OnceLock` never re-inserts it once created.
        crate::db::repository::set_addon_enabled(&db, fixture_instance_id().as_str(), true)
            .expect("re-enable the fixture instance for the rest of the suite");
        let err = err.expect_err("a disabled instance must reject even a caller with a real grant");
        assert_eq!(err.code, ProtocolErrorCode::AppUnavailable);
    }

    /// Locates the next `fn <name>_v1(` (sync or async) definition at or
    /// after `search_from`, returning its name, its body (the balanced
    /// `{ ... }` after the signature), and the offset right after that
    /// body - or `None` once the source is exhausted. A hand-rolled scan
    /// (no regex) mirrors `ml_studio.rs::every_ml_handler_body_calls_a_
    /// matrix_gate`'s style: precise enough for this file's own syntax,
    /// without pulling a parser dependency into a test.
    fn scan_next_v1_handler(source: &str, search_from: usize) -> Option<(&str, &str, usize)> {
        let mut search_from = search_from;
        loop {
            let kw_start = search_from + source[search_from..].find("fn ")?;
            let name_start = kw_start + 3;
            let name_end = name_start
                + source[name_start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
            let name = &source[name_start..name_end];
            if name.ends_with("_v1") && source[name_end..].starts_with('(') {
                let body_start = name_end + source[name_end..].find('{')?;
                let bytes = source.as_bytes();
                let mut depth = 1i32;
                let mut i = body_start + 1;
                while depth > 0 {
                    match bytes[i] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                return Some((name, &source[body_start..i], i));
            }
            search_from = name_end.max(kw_start + 3);
        }
    }

    // =========================================================================
    // PLAN-UI-20260923 B1 / B1b
    // =========================================================================

    /// A fresh admin session on the shared fixture instance: `(ctx, org_id,
    /// user_id)`.
    fn admin_session(db: &DbPool) -> (HandlerContext, String, String) {
        let user_id = format!("u-b1-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(db, &user_id, "org_admin");
        let ctx = handler_ctx(db.clone(), org_context(&org_id, &user_id, &["org.admin"]));
        (ctx, org_id, user_id)
    }

    /// Publishes `(payload, timestamp_ms)` records to partition 0 of `topic`.
    async fn publish_records(ctx: &HandlerContext, topic: &str, records: Vec<(String, i64)>) {
        let g = gate_read(ctx, fixture_instance_id().as_str()).expect("gate");
        let svc = g.svc.clone();
        let bctx = bus_ctx(&g);
        let topic = topic.to_string();
        tokio::task::spawn_blocking(move || {
            // Another test in this module may have installed a fake
            // coordinator on the shared instance, which admits writes as
            // leader; open them the way a real leader handle would.
            svc.local_partition(&bctx, &topic, 0)
                .expect("partition")
                .open_leader_writes();
            svc.publish(
                &bctx,
                &topic,
                bus::PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: records
                        .into_iter()
                        .map(|(payload, timestamp_ms)| bus::PublishRecord {
                            key: None,
                            headers: vec![],
                            payload: Bytes::from(payload),
                            timestamp_ms,
                            schema_id: 0,
                            seq: None,
                        })
                        .collect(),
                },
            )
            .expect("publish");
        })
        .await
        .expect("publish task");
    }

    fn seed_user(db: &DbPool, user_id: &str, display_name: &str) {
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO user_accounts (id, username, password_hash, display_name) \
                 VALUES (?1, ?2, 'x', ?3)",
                rusqlite::params![user_id, format!("login-{user_id}"), display_name],
            )
            .unwrap();
    }

    /// Makes `user_id` a member of `org_id` (creating the organization row
    /// on first use) - what ties a user, and through users a group, to the
    /// organization a bus directory answers for.
    fn seed_org_member(db: &DbPool, org_id: &str, user_id: &str) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, status, created_at) \
             VALUES (?1, ?1, ?1, 'active', '2026-09-29T00:00:00Z')",
            rusqlite::params![org_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             VALUES (?1, ?2, 'role-supervisor', '2026-09-29T00:00:00Z', 'test')",
            rusqlite::params![org_id, user_id],
        )
        .unwrap();
    }

    /// An installed wasm addon that declares the bus host permissions, with
    /// no grant on any instance yet.
    fn seed_bus_addon(db: &DbPool, addon_id: &str, display_name: &str) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, display_name) \
             VALUES (?1, ?1, '1.0.0', ?2)",
            rusqlite::params![addon_id, display_name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO addon_permission_catalog (addon_id, permission_id) VALUES (?1, 'bus.subscribe')",
            rusqlite::params![addon_id],
        )
        .unwrap();
    }

    /// Regression for PLAN-UI §0.1: the lag reads behind `StatsSnapshot`,
    /// `GroupDetail`, `TopicDetail` and `GroupList` used to open a consumer
    /// with `CommitMode::Explicit` under the REAL group id, so every
    /// dashboard poll rewrote the `commit_mode` the group's own program had
    /// chosen. Polls ten times each and requires the row to be untouched -
    /// while the lag itself is still reported.
    #[tokio::test]
    async fn polling_lag_views_never_rewrites_the_groups_commit_mode() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("wyniki.{}", uuid::Uuid::new_v4().simple());
        let group = format!("lekarze-{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(2),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let g = gate_read(&ctx, inst.as_str()).expect("gate");
        let svc = g.svc.clone();
        {
            let (svc, bctx, group, topic) =
                (svc.clone(), bus_ctx(&g), group.clone(), topic.clone());
            tokio::task::spawn_blocking(move || {
                svc.open_consumer(
                    &bctx,
                    &group,
                    std::slice::from_ref(&topic),
                    bus::ConsumerConfig {
                        commit_mode: groups::CommitMode::AutoAfterSuccess,
                    },
                )
                .map(|_| ())
                .expect("the group's own program opens its consumer");
            })
            .await
            .unwrap();
        }
        let now = bus::now_ms();
        publish_records(
            &ctx,
            &topic,
            (0..3).map(|i| (format!("r-{i}"), now)).collect(),
        )
        .await;
        let row = |svc: &bus::BusService| {
            repository::bus_group_get(svc.local_db(), &org_id, &group, &topic)
                .unwrap()
                .expect("group row")
        };
        let before = row(&svc);
        assert_eq!(before.commit_mode, "auto_after_success");

        for _ in 0..10 {
            stats_snapshot_v1(&ctx, inst.as_str()).await.expect("stats");
            group_detail_v1(&ctx, inst.as_str(), group.clone(), topic.clone())
                .await
                .expect("group detail");
            topic_detail_v1(&ctx, inst.as_str(), topic.clone())
                .await
                .expect("topic detail");
            group_list_v1(&ctx, inst.as_str())
                .await
                .expect("group list");
        }

        let after = row(&svc);
        assert_eq!(
            after.commit_mode, "auto_after_success",
            "a read-only poll rewrote the commit mode the consumer chose"
        );
        assert_eq!(after.updated_at_ms, before.updated_at_ms);

        match group_detail_v1(&ctx, inst.as_str(), group.clone(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::GroupDetailResponse { detail } => {
                assert_eq!(detail.commit_mode, "auto_after_success");
                assert_eq!(detail.partitions.iter().map(|p| p.lag).sum::<u64>(), 3);
                assert!(detail.partitions.iter().all(|p| p.committed_offset == 0));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match stats_snapshot_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                let stats = snapshot
                    .groups
                    .iter()
                    .find(|g| g.group == group)
                    .expect("group in the snapshot");
                assert_eq!(stats.lag_total, Some(3));
                assert_eq!(stats.topic, topic);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match group_list_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::GroupListResponse { groups } => {
                let summary = groups.iter().find(|g| g.group == group).expect("listed");
                assert_eq!(summary.lag_total, Some(3));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// A key's consumer group is named after its key; the group of a key
    /// that no longer exists says so and its backlog counts toward no
    /// topic's waiting total, in the snapshot, the list and the detail alike.
    #[tokio::test]
    async fn key_groups_carry_their_keys_name_and_a_gone_keys_group_waits_for_nobody() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("wyniki.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (_, live_key) = repository::create_api_key(
            &db,
            &format!("v-{tag}"),
            "sk-...live",
            &format!("Portal {tag}"),
            "general",
            None,
            60,
        )
        .unwrap();
        let live_group = format!("k:{live_key}.raporty");
        let gone_group = format!("k:{}", uuid::Uuid::new_v4());
        let plain_group = format!("lekarze-{tag}");
        let g = gate_read(&ctx, inst.as_str()).expect("gate");
        for group in [&live_group, &gone_group, &plain_group] {
            repository::bus_group_upsert(
                g.svc.local_db(),
                &repository::DbBusGroup {
                    org_id: org_id.clone(),
                    group_id: group.clone(),
                    topic: topic.clone(),
                    commit_mode: groups::CommitMode::Explicit.as_str().to_string(),
                    paused: false,
                    created_at_ms: 0,
                    updated_at_ms: 0,
                },
            )
            .unwrap();
        }
        let now = bus::now_ms();
        publish_records(
            &ctx,
            &topic,
            (0..3).map(|i| (format!("r-{i}"), now)).collect(),
        )
        .await;

        match stats_snapshot_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                let of = |id: &str| {
                    snapshot
                        .groups
                        .iter()
                        .find(|g| g.group == id)
                        .expect("group")
                };
                assert_eq!(
                    of(&live_group).key_name.as_deref(),
                    Some(format!("Portal {tag}").as_str())
                );
                assert!(!of(&live_group).key_gone);
                assert!(of(&gone_group).key_gone);
                assert_eq!(of(&gone_group).key_name, None);
                assert_eq!(
                    of(&gone_group).lag_total,
                    Some(3),
                    "its own backlog is still shown"
                );
                assert_eq!(
                    (of(&plain_group).key_name.clone(), of(&plain_group).key_gone),
                    (None, false)
                );
                let topic_row = snapshot
                    .topics
                    .iter()
                    .find(|t| t.topic == topic)
                    .expect("topic");
                assert_eq!(
                    topic_row.total_lag, 6,
                    "the gone key's backlog waits for nobody"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match group_list_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::GroupListResponse { groups } => {
                let gone = groups
                    .iter()
                    .find(|g| g.group == gone_group)
                    .expect("listed");
                assert!(gone.key_gone);
                let live = groups
                    .iter()
                    .find(|g| g.group == live_group)
                    .expect("listed");
                assert_eq!(
                    live.key_name.as_deref(),
                    Some(format!("Portal {tag}").as_str())
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match group_detail_v1(&ctx, inst.as_str(), gone_group.clone(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::GroupDetailResponse { detail } => assert!(detail.key_gone),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn topic_detail_reports_access_admin_labels_and_oldest_record_time() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, admin_id) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("wizyty.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                content_type: Some("application/hl7-v2".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        publish_records(&ctx, &topic, vec![("MSH|a".to_string(), 1_750_000_000_000)]).await;

        let admin_name = format!("Anna Kowalska {}", uuid::Uuid::new_v4().simple());
        seed_user(&db, &admin_id, &admin_name);
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            admin_id.clone(),
            "allow".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("acl set");

        match topic_detail_v1(&ctx, inst.as_str(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::TopicDetailResponse {
                partitions,
                access,
                admin_labels,
                ..
            } => {
                assert_eq!(
                    access,
                    Some(BusTopicAccessWire {
                        can_read: true,
                        can_write: true,
                        can_admin: true,
                    })
                );
                assert_eq!(admin_labels, vec![admin_name.clone()]);
                assert_eq!(partitions[0].earliest_timestamp_ms, Some(1_750_000_000_000));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match topic_list_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::TopicListResponse { topics } => {
                let row = topics.iter().find(|t| t.name == topic).expect("listed");
                assert_eq!(row.content_type, "application/hl7-v2");
                assert_eq!(row.schema_id, None);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        topic_update_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                description: Some("Wyniki badań".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("describe the topic");

        // A reader without the org Admin role (and without bus.write) sees
        // the administrators by name and no admin/write rights of its own.
        let reader_id = format!("u-reader-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&org_id, &reader_id, &[]));
        match topic_detail_v1(&reader, inst.as_str(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::TopicDetailResponse {
                topic: cfg,
                access,
                admin_labels,
                partitions,
                ..
            } => {
                assert_eq!(cfg.description, "Wyniki badań");
                assert!(cfg.created_by.is_some());
                let access = access.expect("access");
                assert!(access.can_read);
                assert!(!access.can_write);
                assert!(!access.can_admin);
                assert_eq!(admin_labels, vec![admin_name.clone()]);
                assert_eq!(partitions.len(), 1);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // An explicit read deny: the config still comes back, the data does
        // not, and `access` says why.
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            reader_id.clone(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("acl deny");
        match topic_detail_v1(&reader, inst.as_str(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::TopicDetailResponse {
                topic: cfg,
                partitions,
                groups,
                access,
                ..
            } => {
                assert_eq!(cfg.name, topic);
                assert!(partitions.is_empty());
                assert!(groups.is_empty());
                assert!(!access.expect("access").can_read);
                // What the topic carries and who runs it is withheld too.
                assert_eq!(cfg.description, "");
                assert_eq!((cfg.created_by, cfg.created_by_label), (None, None));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn acl_and_field_policy_rows_carry_subject_labels() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("pacjenci.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let (user_id, group_id) = (format!("u-{suffix}"), format!("g-{suffix}"));
        let (outsider_id, addon_id) = (format!("o-{suffix}"), format!("addon-{suffix}"));
        seed_user(&db, &user_id, "Tomasz Nowak");
        seed_user(&db, &outsider_id, "Spoza organizacji");
        seed_org_member(&db, &org_id, &user_id);
        seed_org_member(&db, &format!("{org_id}-other"), &outsider_id);
        seed_bus_addon(&db, &addon_id, "Asystent lekarza");
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO user_groups (id, name) VALUES ('{group_id}', 'Lekarze {suffix}'); \
                 INSERT INTO group_members (group_id, user_id) VALUES ('{group_id}', '{user_id}'); \
                 INSERT INTO group_members (group_id, user_id) VALUES ('{group_id}', '{outsider_id}');"
            ))
            .unwrap();
        for (kind, id) in [
            ("user", &user_id),
            ("group", &group_id),
            ("addon", &addon_id),
        ] {
            acl_set_v1(
                &ctx,
                inst.as_str(),
                topic.clone(),
                kind.to_string(),
                id.clone(),
                "allow".to_string(),
                "read".to_string(),
            )
            .await
            .expect("acl set");
        }
        field_policy_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "group".to_string(),
            group_id.clone(),
            "read".to_string(),
            vec!["id".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect("field policy set");

        match acl_list_v1(&ctx, inst.as_str(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::AclListResponse { entries } => {
                let user = entries.iter().find(|e| e.subject_id == user_id).unwrap();
                assert_eq!(user.subject_label.as_deref(), Some("Tomasz Nowak"));
                assert_eq!(user.member_count, None);
                let group = entries.iter().find(|e| e.subject_id == group_id).unwrap();
                assert_eq!(group.subject_label, Some(format!("Lekarze {suffix}")));
                // Two members, one of them in another organization: the
                // count is the caller's organization's, like the directory.
                assert_eq!(group.member_count, Some(1));
                let addon = entries.iter().find(|e| e.subject_id == addon_id).unwrap();
                assert_eq!(addon.subject_type, "addon");
                assert_eq!(addon.subject_label.as_deref(), Some("Asystent lekarza"));
                assert_eq!(addon.member_count, None);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match field_policy_list_v1(&ctx, inst.as_str(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::FieldPolicyListResponse { policies } => {
                assert_eq!(policies.len(), 1);
                assert_eq!(policies[0].subject_label, Some(format!("Lekarze {suffix}")));
                assert_eq!(policies[0].member_count, Some(1));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn schema_subjects_report_the_topics_using_them_and_the_authors_name() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, user_id) = admin_session(&db);
        seed_user(&db, &user_id, "Anna Kowalska");
        let inst = fixture_instance_id();
        let subject = format!("wizyta-{}", uuid::Uuid::new_v4().simple());
        schema_register_v1(
            &ctx,
            inst.as_str(),
            subject.clone(),
            "json_schema".to_string(),
            r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#
                .to_string(),
            None,
        )
        .await
        .expect("register");
        let topic = format!("wizyty.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                content_type: Some("application/json".to_string()),
                schema_id: Some(subject.clone()),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        match schema_subject_list_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::SchemaSubjectListResponse { subjects } => {
                let row = subjects.iter().find(|s| s.subject == subject).unwrap();
                assert_eq!(row.used_by_topics, vec![topic.clone()]);
                assert_eq!(row.created_by_label.as_deref(), Some("Anna Kowalska"));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match schema_version_list_v1(&ctx, inst.as_str(), subject.clone())
            .await
            .unwrap()
        {
            BusPayload::SchemaVersionListResponse { versions } => {
                assert_eq!(
                    versions[0].created_by_label.as_deref(),
                    Some("Anna Kowalska")
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match topic_list_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::TopicListResponse { topics } => {
                let row = topics.iter().find(|t| t.name == topic).unwrap();
                assert_eq!(row.schema_id.as_deref(), Some(subject.as_str()));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// A topic with `validation = dlq` quarantines violating records into
    /// `__dlq.<topic>` - the real DLQ path, with `dlq.rejected_at_ms` set.
    /// Returns the source topic name.
    async fn topic_with_rejected_records(ctx: &HandlerContext, rejected: usize) -> String {
        let inst = fixture_instance_id();
        let subject = format!("zlecenie-{}", uuid::Uuid::new_v4().simple());
        schema_register_v1(
            ctx,
            inst.as_str(),
            subject.clone(),
            "json_schema".to_string(),
            r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#
                .to_string(),
            None,
        )
        .await
        .expect("register");
        let topic = format!("zlecenia.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                content_type: Some("application/json".to_string()),
                schema_id: Some(subject),
                validation: Some("dlq".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        let now = bus::now_ms();
        publish_records(
            ctx,
            &topic,
            (0..rejected)
                .map(|i| (format!(r#"{{"missing_id":{i}}}"#), now))
                .collect(),
        )
        .await;
        topic
    }

    /// A one-partition topic whose first `failed` records each exhausted
    /// their single delivery attempt of group "g": DLQ offsets 0..failed.
    async fn topic_with_failed_records(ctx: &HandlerContext, failed: u64) -> String {
        let inst = fixture_instance_id();
        let topic = format!("wyniki.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                max_delivery_attempts: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        let g = gate_read(ctx, inst.as_str()).expect("gate");
        let (svc, bctx, t) = (g.svc.clone(), bus_ctx(&g), topic.clone());
        tokio::task::spawn_blocking(move || {
            for i in 0..failed {
                let payload = Bytes::from(format!("payload-{i}"));
                svc.publish(
                    &bctx,
                    &t,
                    bus::PublishBatch {
                        partition: Some(0),
                        producer: None,
                        records: vec![bus::PublishRecord {
                            key: None,
                            headers: vec![],
                            payload: payload.clone(),
                            timestamp_ms: bus::now_ms(),
                            schema_id: 0,
                            seq: None,
                        }],
                    },
                )
                .expect("publish");
                let fetched = bus::FetchedRecordMeta {
                    topic: t.clone(),
                    partition: 0,
                    offset: i,
                    timestamp_ms: bus::now_ms(),
                    key: None,
                    headers: vec![],
                    payload,
                    schema_id: 0,
                };
                svc.note_delivery_failure(
                    &bctx,
                    "g",
                    &t,
                    0,
                    i,
                    &fetched,
                    dlq::DlqReason::ConsumerError,
                    "boom",
                )
                .expect("to the DLQ");
            }
        })
        .await
        .expect("setup task");
        topic
    }

    async fn source_high_watermark(ctx: &HandlerContext, topic: &str) -> u64 {
        let g = gate_read(ctx, fixture_instance_id().as_str()).expect("gate");
        let (svc, bctx, t) = (g.svc.clone(), bus_ctx(&g), topic.to_string());
        tokio::task::spawn_blocking(move || {
            svc.partition_stats(&bctx, &t, 0).unwrap().high_watermark
        })
        .await
        .unwrap()
    }

    async fn dlq_depth(ctx: &HandlerContext, topic: &str) -> u64 {
        match stats_snapshot_v1(ctx, fixture_instance_id().as_str())
            .await
            .unwrap()
        {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                snapshot
                    .topics
                    .iter()
                    .find(|t| t.topic == topic)
                    .unwrap()
                    .dlq_depth
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// `(retried, failed, skipped_rejected)` of one "Ponów wszystkie".
    async fn retry_all(ctx: &HandlerContext, topic: &str, max: u32) -> (u32, u32, u32) {
        match dlq_retry_all_v1(ctx, fixture_instance_id().as_str(), topic.to_string(), max)
            .await
            .expect("retry all")
        {
            BusPayload::DlqRetryAllResponse {
                retried,
                failed,
                skipped_rejected,
            } => (retried, failed, skipped_rejected),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// "Ponów" takes the message off the list and the counters, and a
    /// second "Ponów" of it - or "Ponów wszystkie" after it - does not send
    /// it to the topic's consumers again.
    #[tokio::test]
    async fn a_retried_dlq_record_leaves_the_list_and_is_never_republished_twice() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_failed_records(&ctx, 3).await;
        assert_eq!(source_high_watermark(&ctx, &topic).await, 3);

        dlq_retry_v1(&ctx, inst.as_str(), topic.clone(), 0, 1)
            .await
            .expect("retry");
        assert_eq!(dlq_list_offsets(&ctx, topic.clone()).await, vec![0, 2]);
        assert_eq!(dlq_depth(&ctx, &topic).await, 2);
        let err = dlq_retry_v1(&ctx, inst.as_str(), topic.clone(), 0, 1)
            .await
            .expect_err("a retried record is not retried again");
        assert!(
            err.message.contains("bus.dlq_record_handled"),
            "{}",
            err.message
        );
        assert_eq!(source_high_watermark(&ctx, &topic).await, 4);

        assert_eq!(retry_all(&ctx, &topic, 10).await, (2, 0, 0));
        assert_eq!(retry_all(&ctx, &topic, 10).await, (0, 0, 0));
        assert_eq!(dlq_depth(&ctx, &topic).await, 0);
        assert!(dlq_list_offsets(&ctx, topic.clone()).await.is_empty());
        assert_eq!(
            source_high_watermark(&ctx, &topic).await,
            6,
            "each unprocessed message went back exactly once"
        );
    }

    /// "Ponów wszystkie" reads past records already handled at the head of
    /// the DLQ: a batch is not empty only because the oldest ones were
    /// retried or discarded before.
    #[tokio::test]
    async fn dlq_retry_all_reaches_past_handled_records() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_failed_records(&ctx, 7).await;
        for offset in 0..5 {
            dlq_discard_v1(&ctx, inst.as_str(), topic.clone(), 0, offset)
                .await
                .expect("discard");
        }
        assert_eq!(retry_all(&ctx, &topic, 2).await, (2, 0, 0));
        assert_eq!(dlq_depth(&ctx, &topic).await, 0);
    }

    /// A message rejected when it was written stays where it is: the
    /// topic's validation would only send it back as a new record. The
    /// answer says how many were left, so the operator knows to discard
    /// them instead of clicking "Ponów wszystkie" again.
    #[tokio::test]
    async fn dlq_retry_all_leaves_records_rejected_at_write() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let topic = topic_with_rejected_records(&ctx, 3).await;
        assert_eq!(retry_all(&ctx, &topic, 10).await, (0, 0, 3));
        assert_eq!(dlq_list_offsets(&ctx, topic.clone()).await, vec![0, 1, 2]);
        assert_eq!(dlq_depth(&ctx, &topic).await, 3);
    }

    /// Without administration of the topic "Ponów wszystkie" is refused as
    /// a whole instead of answering "0 retried, N failed".
    #[tokio::test]
    async fn dlq_retry_all_without_topic_administration_is_refused() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, user_id) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_failed_records(&ctx, 2).await;
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            user_id,
            "deny".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("deny administration");
        let err = dlq_retry_all_v1(&ctx, inst.as_str(), topic.clone(), 10)
            .await
            .expect_err("refused");
        assert!(
            err.message.contains("bus.permission_denied"),
            "{}",
            err.message
        );
        assert_eq!(source_high_watermark(&ctx, &topic).await, 2);
    }

    /// The newest page skips the handled records instead of coming back
    /// short or empty when the newest messages were already retried.
    #[tokio::test]
    async fn dlq_list_newest_first_skips_the_newest_handled_records() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_rejected_records(&ctx, 7).await;
        for offset in [4, 5, 6] {
            dlq_discard_v1(&ctx, inst.as_str(), topic.clone(), 0, offset)
                .await
                .expect("discard");
        }
        let page = |from: Vec<BusPartitionOffsetWire>| {
            let ctx = &ctx;
            let topic = topic.clone();
            async move {
                match dlq_list_v1(
                    ctx,
                    fixture_instance_id().as_str(),
                    topic,
                    None,
                    from,
                    3,
                    None,
                    true,
                )
                .await
                .expect("dlq list")
                {
                    BusPayload::DlqListResponse { result } => result,
                    other => panic!("unexpected response: {other:?}"),
                }
            }
        };
        let first = page(vec![]).await;
        assert_eq!(
            first.records.iter().map(|r| r.offset).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert!(first.has_more);
        let next = first
            .partitions
            .iter()
            .map(|p| BusPartitionOffsetWire {
                partition: p.partition,
                offset: p.next_offset,
            })
            .collect();
        let second = page(next).await;
        assert_eq!(
            second.records.iter().map(|r| r.offset).collect::<Vec<_>>(),
            vec![0]
        );
        assert!(!second.has_more);
    }

    /// Records of `bus.messages.browse` the reads of `topic` wrote, summed
    /// from their `count=` detail - how many log records were read.
    fn browsed_records(db: &DbPool, topic: &str) -> u64 {
        repository::list_audit_logs(
            db,
            &AuditLogFilters {
                action: Some("bus.messages.browse".to_string()),
                ..Default::default()
            },
            0,
            1000,
        )
        .expect("list audit logs")
        .iter()
        .filter(|row| row.resource.as_deref() == Some(topic))
        .filter_map(|row| {
            let details = row.details.as_deref()?;
            let at = details.find("count=")? + "count=".len();
            details[at..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<u64>()
                .ok()
        })
        .sum()
    }

    /// A newest-first page reads only the waiting records it returns: the
    /// handled ones between them are stepped over from the marker set, not
    /// read from the log.
    #[tokio::test]
    async fn dlq_list_newest_first_does_not_read_handled_records() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_rejected_records(&ctx, 7).await;
        for offset in 1..=5 {
            dlq_discard_v1(&ctx, inst.as_str(), topic.clone(), 0, offset)
                .await
                .expect("discard");
        }
        let dlq_topic = dlq::dlq_topic_name(&topic);
        let before = browsed_records(&db, &dlq_topic);
        let page = match dlq_list_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            None,
            vec![],
            2,
            None,
            true,
        )
        .await
        .expect("dlq list")
        {
            BusPayload::DlqListResponse { result } => result,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(
            page.records.iter().map(|r| r.offset).collect::<Vec<_>>(),
            vec![6, 0]
        );
        assert!(!page.has_more);
        assert_eq!(
            browsed_records(&db, &dlq_topic) - before,
            2,
            "the two waiting records, none of the five handled between them"
        );
    }

    /// A two-partition topic whose records, keyed by `keys` in this order,
    /// each exhausted their single delivery attempt of group "g" with
    /// `failed_payload` (the payload the consumer saw). A keyed DLQ record
    /// lands on the DLQ partition its key hashes to, and the records arrive
    /// in order, a few milliseconds apart.
    async fn two_partition_topic_with_failures(
        ctx: &HandlerContext,
        options: BusTopicOptionsWire,
        failures: Vec<(&'static str, &'static str)>,
    ) -> String {
        let inst = fixture_instance_id();
        let topic = format!("wyniki.{}", uuid::Uuid::new_v4().simple());
        // The DLQ keeps the record as the log holds it, so a record the
        // topic's schema rejects is one that was published before the schema
        // was bound: the schema and its validation are bound after the
        // records are in.
        let (schema_id, validation) = (options.schema_id.clone(), options.validation.clone());
        topic_create_v1(
            ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(2),
                max_delivery_attempts: Some(1),
                schema_id: None,
                validation: None,
                ..options
            },
        )
        .await
        .expect("topic create");
        let g = gate_read(ctx, inst.as_str()).expect("gate");
        let (svc, bctx, t) = (g.svc.clone(), bus_ctx(&g), topic.clone());
        tokio::task::spawn_blocking(move || {
            for (key, failed_payload) in failures {
                let key = Bytes::from_static(key.as_bytes());
                let published = svc
                    .publish(
                        &bctx,
                        &t,
                        bus::PublishBatch {
                            partition: None,
                            producer: None,
                            records: vec![bus::PublishRecord {
                                key: Some(key.clone()),
                                headers: vec![],
                                payload: Bytes::from_static(failed_payload.as_bytes()),
                                timestamp_ms: bus::now_ms(),
                                schema_id: 0,
                                seq: None,
                            }],
                        },
                    )
                    .expect("publish")
                    .single_partition()
                    .expect("one partition");
                let fetched = bus::FetchedRecordMeta {
                    topic: t.clone(),
                    partition: published.partition,
                    offset: published.base_offset,
                    timestamp_ms: bus::now_ms(),
                    key: Some(key),
                    headers: vec![],
                    payload: Bytes::from_static(failed_payload.as_bytes()),
                    schema_id: 0,
                };
                svc.note_delivery_failure(
                    &bctx,
                    "g",
                    &t,
                    published.partition,
                    published.base_offset,
                    &fetched,
                    dlq::DlqReason::ConsumerError,
                    "boom",
                )
                .expect("to the DLQ");
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            if schema_id.is_some() || validation.is_some() {
                svc.update_topic(
                    &bctx,
                    &t,
                    topics::TopicOptions {
                        schema_id,
                        validation: validation
                            .as_deref()
                            .and_then(topics::ValidationMode::parse),
                        ..Default::default()
                    },
                )
                .expect("bind the schema");
            }
        })
        .await
        .expect("setup task");
        topic
    }

    /// A key that hashes to `partition` of two.
    fn key_on_partition(partition: u32) -> &'static str {
        ["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7"]
            .into_iter()
            .find(|k| bus::partition_for_key(k.as_bytes(), 2) == partition)
            .expect("a key for each of two partitions")
    }

    /// "Ponów wszystkie" takes the oldest arrivals first across all
    /// partitions: with room for one, the message that became unprocessed
    /// first goes back even though it sits on the higher partition.
    #[tokio::test]
    async fn dlq_retry_all_is_oldest_first_across_partitions() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let (older, newer) = (key_on_partition(1), key_on_partition(0));
        let topic = two_partition_topic_with_failures(
            &ctx,
            BusTopicOptionsWire::default(),
            vec![(older, "first"), (newer, "second")],
        )
        .await;

        assert_eq!(retry_all(&ctx, &topic, 1).await, (1, 0, 0));
        let left = match dlq_list_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic.clone(),
            None,
            vec![],
            10,
            None,
            false,
        )
        .await
        .expect("dlq list")
        {
            BusPayload::DlqListResponse { result } => result.records,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].partition, 0, "the newer one, on partition 0, waits");
    }

    /// A message the topic's validation rejects again on its way back is
    /// sent to the unprocessed messages as a new record: "Ponów wszystkie"
    /// counts it as not retried, and "Ponów" answers 0 accepted.
    #[tokio::test]
    async fn a_retry_rejected_again_by_validation_is_not_counted_as_retried() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let subject = format!("wynik-{}", uuid::Uuid::new_v4().simple());
        schema_register_v1(
            &ctx,
            inst.as_str(),
            subject.clone(),
            "json_schema".to_string(),
            r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#
                .to_string(),
            None,
        )
        .await
        .expect("register");
        let topic = two_partition_topic_with_failures(
            &ctx,
            BusTopicOptionsWire {
                content_type: Some("application/json".to_string()),
                schema_id: Some(subject),
                validation: Some("dlq".to_string()),
                ..Default::default()
            },
            vec![
                (key_on_partition(0), r#"{"missing_id":1}"#),
                (key_on_partition(0), r#"{"missing_id":2}"#),
            ],
        )
        .await;

        assert_eq!(retry_all(&ctx, &topic, 1).await, (0, 1, 0));
        match dlq_retry_v1(&ctx, inst.as_str(), topic.clone(), 0, 1)
            .await
            .expect("retry")
        {
            BusPayload::DlqRetryResponse { accepted } => assert_eq!(accepted, 0),
            other => panic!("unexpected response: {other:?}"),
        }
        assert_eq!(
            dlq_depth(&ctx, &topic).await,
            2,
            "both came back as new records"
        );
    }

    /// A newest-first page reads each partition lazily: when the newest
    /// messages all sit on one partition, the other one is read only for
    /// its first chunk, not for a whole page of its own.
    #[tokio::test]
    async fn dlq_list_newest_first_reads_partitions_lazily() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let (quiet, busy) = (key_on_partition(1), key_on_partition(0));
        let mut failures = vec![(quiet, "old"); 10];
        failures.extend(vec![(busy, "new"); 10]);
        let topic =
            two_partition_topic_with_failures(&ctx, BusTopicOptionsWire::default(), failures).await;
        let dlq_topic = dlq::dlq_topic_name(&topic);
        let before = browsed_records(&db, &dlq_topic);
        let page = match dlq_list_v1(
            &ctx,
            fixture_instance_id().as_str(),
            topic.clone(),
            None,
            vec![],
            10,
            None,
            true,
        )
        .await
        .expect("dlq list")
        {
            BusPayload::DlqListResponse { result } => result,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(page.records.len(), 10);
        assert!(page.records.iter().all(|r| r.partition == 0));
        assert_eq!(
            browsed_records(&db, &dlq_topic) - before,
            15,
            "two chunks of five from the busy partition, one from the quiet one"
        );
    }

    /// "Ponów wszystkie" reads a bounded number of waiting records per
    /// partition: messages rejected at write at the head of the DLQ stay
    /// listed and are not read past the cap on every call.
    #[tokio::test]
    async fn dlq_retry_all_caps_the_records_it_reads() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let topic = topic_with_rejected_records(&ctx, 3).await;
        let dlq_topic = dlq::dlq_topic_name(&topic);
        let g = gate_read(&ctx, fixture_instance_id().as_str()).expect("gate");
        let (bctx, t) = (bus_ctx(&g), dlq_topic.clone());
        let before = browsed_records(&db, &dlq_topic);
        let (picked, skipped) = tokio::task::spawn_blocking(move || {
            retryable_dlq_records(&bctx, &t, 1, 10, 2).expect("pick")
        })
        .await
        .unwrap();
        assert!(picked.is_empty());
        assert_eq!(skipped, 2);
        assert_eq!(browsed_records(&db, &dlq_topic) - before, 2);
    }

    /// The read cap is one budget for the whole call, shared by the
    /// partitions - not a cap per partition that grows with their number.
    #[tokio::test]
    async fn dlq_retry_all_shares_one_read_budget_across_partitions() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let mut failures = vec![(key_on_partition(0), "a"); 5];
        failures.extend(vec![(key_on_partition(1), "b"); 5]);
        let topic =
            two_partition_topic_with_failures(&ctx, BusTopicOptionsWire::default(), failures).await;
        let dlq_topic = dlq::dlq_topic_name(&topic);
        let g = gate_read(&ctx, fixture_instance_id().as_str()).expect("gate");
        let (bctx, t) = (bus_ctx(&g), dlq_topic.clone());
        let before = browsed_records(&db, &dlq_topic);
        let (picked, _) = tokio::task::spawn_blocking(move || {
            retryable_dlq_records(&bctx, &t, 2, 10, 4).expect("pick")
        })
        .await
        .unwrap();
        assert_eq!(picked.len(), 4);
        assert_eq!(browsed_records(&db, &dlq_topic) - before, 4);
    }

    /// `newest_first` pages a DLQ backwards: following each partition's
    /// `next_offset` visits every waiting record exactly once, newest first,
    /// and never returns a discarded one.
    #[tokio::test]
    async fn dlq_list_newest_first_pages_backwards_without_gaps_or_repeats() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_rejected_records(&ctx, 7).await;
        dlq_discard_v1(&ctx, inst.as_str(), topic.clone(), 0, 3)
            .await
            .expect("discard offset 3");

        let mut seen = Vec::new();
        let mut from_offsets: Vec<BusPartitionOffsetWire> = Vec::new();
        for _ in 0..10 {
            let result = match dlq_list_v1(
                &ctx,
                inst.as_str(),
                topic.clone(),
                None,
                from_offsets.clone(),
                3,
                None,
                true,
            )
            .await
            .expect("dlq list")
            {
                BusPayload::DlqListResponse { result } => result,
                other => panic!("unexpected response: {other:?}"),
            };
            seen.extend(result.records.iter().map(|r| r.offset));
            if !result.has_more {
                break;
            }
            from_offsets = result
                .partitions
                .iter()
                .map(|p| BusPartitionOffsetWire {
                    partition: p.partition,
                    offset: p.next_offset,
                })
                .collect();
        }
        assert_eq!(seen, vec![6, 5, 4, 2, 1, 0]);

        let err = dlq_list_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            Some(4),
            vec![],
            3,
            None,
            true,
        )
        .await
        .expect_err("a scalar from_offset cannot page backwards");
        assert!(err.message.contains("newest_first"), "{}", err.message);

        match stats_snapshot_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                let row = snapshot.topics.iter().find(|t| t.topic == topic).unwrap();
                assert_eq!(row.dlq_depth, 6);
                assert_eq!(row.dlq_last_hour, 6, "all six arrived just now");
                let last = row.dlq_last_at_ms.expect("newest arrival");
                assert!((bus::now_ms() - last).abs() < 60_000);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// B1b end to end: two sampling rounds with a growing lag are persisted
    /// and read back through `LagHistory`, and the group's `StatsSnapshot`
    /// row carries the trend the service derived from them.
    #[tokio::test]
    async fn lag_history_is_persisted_and_feeds_the_rising_trend() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("faktury.{}", uuid::Uuid::new_v4().simple());
        let group = format!("ksiegowosc-{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        let g = gate_read(&ctx, inst.as_str()).expect("gate");
        let svc = g.svc.clone();
        {
            let (svc, bctx, group, topic) =
                (svc.clone(), bus_ctx(&g), group.clone(), topic.clone());
            tokio::task::spawn_blocking(move || {
                svc.open_consumer(
                    &bctx,
                    &group,
                    std::slice::from_ref(&topic),
                    bus::ConsumerConfig {
                        commit_mode: groups::CommitMode::Explicit,
                    },
                )
                .map(|_| ())
                .expect("consumer");
            })
            .await
            .unwrap();
        }
        // In the future: the fixture engine's own sampler thread samples
        // at real time, and a trend ignores samples older than its newest.
        let t0 = bus::now_ms() + 3_600_000;
        publish_records(&ctx, &topic, vec![("a".to_string(), t0)]).await;
        {
            let svc = svc.clone();
            tokio::task::spawn_blocking(move || svc.sample_lag_history(t0))
                .await
                .unwrap();
        }
        publish_records(
            &ctx,
            &topic,
            vec![("b".to_string(), t0), ("c".to_string(), t0)],
        )
        .await;
        {
            let svc = svc.clone();
            tokio::task::spawn_blocking(move || svc.sample_lag_history(t0 + 60_000))
                .await
                .unwrap();
        }

        match lag_history_v1(&ctx, inst.as_str(), Some(topic.clone()), None, None)
            .await
            .expect("lag history")
        {
            BusPayload::LagHistoryResponse {
                groups,
                sample_interval_ms,
                ..
            } => {
                assert_eq!(sample_interval_ms, 60_000);
                assert_eq!(groups.len(), 1);
                let series = &groups[0];
                assert_eq!(series.group, group);
                let lags: Vec<(i64, u64)> = series
                    .samples
                    .iter()
                    .map(|s| (s.at_ms, s.lag_total))
                    .collect();
                assert!(lags.contains(&(t0, 1)), "{lags:?}");
                assert!(lags.contains(&(t0 + 60_000, 3)), "{lags:?}");
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match stats_snapshot_v1(&ctx, inst.as_str()).await.unwrap() {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                let row = snapshot.groups.iter().find(|g| g.group == group).unwrap();
                assert_eq!(row.lag_rising_since_ms, Some(t0));
                assert_eq!(row.consume_rate_per_min, Some(0));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        // A topic filter that matches nothing returns nothing.
        match lag_history_v1(&ctx, inst.as_str(), Some("nie.ma".to_string()), None, None)
            .await
            .unwrap()
        {
            BusPayload::LagHistoryResponse { groups, topics, .. } => {
                assert!(groups.is_empty());
                assert!(topics.is_empty());
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // PLAN-UI review 1: a reader denied read on the topic sees neither
        // the lag nor anything derived from it - no trend in the snapshot,
        // no series in the history (group or DLQ).
        let reader_id = format!("u-reader-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&g.org_id, &reader_id, &[]));
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            reader_id.clone(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("acl deny");
        match stats_snapshot_v1(&reader, inst.as_str()).await.unwrap() {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                assert!(
                    snapshot.groups.iter().all(|g| g.group != group),
                    "a group of an unreadable topic leaked, with its lag and trend"
                );
            }
            other => panic!("unexpected response: {other:?}"),
        }
        for (t, gr) in [(Some(topic.clone()), None), (None, Some(group.clone()))] {
            match lag_history_v1(&reader, inst.as_str(), t, gr, None)
                .await
                .unwrap()
            {
                BusPayload::LagHistoryResponse { groups, topics, .. } => {
                    assert!(groups.is_empty());
                    assert!(topics.is_empty());
                }
                other => panic!("unexpected response: {other:?}"),
            }
        }
    }

    /// PLAN-UI review 1: the DLQ series follows the DLQ's own read check,
    /// which for `__dlq.<topic>` is read on the source topic.
    #[tokio::test]
    async fn lag_history_hides_the_dlq_series_from_a_reader_without_read() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = topic_with_rejected_records(&ctx, 2).await;
        let svc = gate_read(&ctx, inst.as_str()).expect("gate").svc.clone();
        let at = bus::now_ms() + 3_600_000;
        tokio::task::spawn_blocking(move || svc.sample_lag_history(at))
            .await
            .unwrap();
        match lag_history_v1(&ctx, inst.as_str(), Some(topic.clone()), None, None)
            .await
            .unwrap()
        {
            BusPayload::LagHistoryResponse { topics, .. } => {
                assert_eq!(topics.len(), 1);
                assert_eq!(topics[0].samples.last().map(|s| s.dlq_depth), Some(2));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        let reader_id = format!("u-reader-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&org_id, &reader_id, &[]));
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            reader_id,
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("acl deny");
        match lag_history_v1(&reader, inst.as_str(), Some(topic), None, None)
            .await
            .unwrap()
        {
            BusPayload::LagHistoryResponse { groups, topics, .. } => {
                assert!(groups.is_empty());
                assert!(topics.is_empty());
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// Two topics of one org, each with one consumer group row, and a
    /// reader holding `bus.read` whom `hidden`'s ACL denies read. Rows are
    /// written straight into `bus_groups` - `open_consumer` would depend on
    /// whichever coordinator another test left on the shared instance.
    async fn groups_with_a_reader_denied_one_topic(
        db: &DbPool,
    ) -> (HandlerContext, HandlerContext, String, String) {
        let (admin, org_id, _) = admin_session(db);
        let inst = fixture_instance_id();
        let visible = format!("widoczny.{}", uuid::Uuid::new_v4().simple());
        let hidden = format!("ukryty.{}", uuid::Uuid::new_v4().simple());
        let svc = gate_read(&admin, inst.as_str()).expect("gate").svc.clone();
        for (topic, group, paused) in [(&visible, "czytelnik", false), (&hidden, "tajny", true)] {
            topic_create_v1(
                &admin,
                inst.as_str(),
                topic.clone(),
                BusTopicOptionsWire {
                    partitions: Some(1),
                    ..Default::default()
                },
            )
            .await
            .expect("topic create");
            repository::bus_group_upsert(
                svc.local_db(),
                &repository::DbBusGroup {
                    org_id: org_id.clone(),
                    group_id: group.to_string(),
                    topic: topic.clone(),
                    commit_mode: groups::CommitMode::Explicit.as_str().to_string(),
                    paused,
                    created_at_ms: 0,
                    updated_at_ms: 0,
                },
            )
            .expect("group row");
        }
        let reader_id = format!("u-reader-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&org_id, &reader_id, &[]));
        acl_set_v1(
            &admin,
            inst.as_str(),
            hidden.clone(),
            "user".to_string(),
            reader_id,
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("acl deny");
        (admin, reader, visible, hidden)
    }

    async fn listed_groups(ctx: &HandlerContext) -> Vec<BusGroupSummaryWire> {
        match group_list_v1(ctx, fixture_instance_id().as_str())
            .await
            .expect("group list")
        {
            BusPayload::GroupListResponse { groups } => groups,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// A consumer group describes who reads a topic: someone who may not
    /// read the topic must not learn its groups from any list, count or
    /// detail lookup - and `can_admin` follows the topic page's rule.
    #[tokio::test]
    async fn groups_of_an_unreadable_topic_are_invisible_to_the_reader() {
        let (_guard, db) = bus_fixture();
        let (admin, reader, visible, hidden) = groups_with_a_reader_denied_one_topic(&db).await;
        let inst = fixture_instance_id();

        let admin_groups = listed_groups(&admin).await;
        assert_eq!(admin_groups.len(), 2, "{admin_groups:?}");
        assert!(
            admin_groups.iter().all(|g| g.can_admin),
            "an org admin with bus.admin may manage every group: {admin_groups:?}"
        );

        let reader_groups = listed_groups(&reader).await;
        assert_eq!(
            reader_groups
                .iter()
                .map(|g| (g.group.as_str(), g.topic.as_str()))
                .collect::<Vec<_>>(),
            vec![("czytelnik", visible.as_str())]
        );
        assert!(!reader_groups[0].can_admin, "a reader manages nothing");

        match stats_snapshot_v1(&reader, inst.as_str())
            .await
            .expect("stats snapshot")
        {
            BusPayload::StatsSnapshotResponse { snapshot } => {
                assert_eq!(
                    snapshot
                        .groups
                        .iter()
                        .map(|g| g.group.as_str())
                        .collect::<Vec<_>>(),
                    vec!["czytelnik"]
                );
                assert_eq!(snapshot.group_count, 1);
                assert_eq!(snapshot.paused_group_count, 0, "the paused group is hidden");
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let hidden_err = group_detail_v1(&reader, inst.as_str(), "tajny".to_string(), hidden)
            .await
            .expect_err("an unreadable topic's group is not found");
        let missing_err = group_detail_v1(
            &reader,
            inst.as_str(),
            "nie-ma-takiej".to_string(),
            visible.clone(),
        )
        .await
        .expect_err("a missing group is not found");
        assert_eq!(hidden_err.code, missing_err.code);
        assert!(
            hidden_err.message.starts_with("bus.group_not_found"),
            "{}",
            hidden_err.message
        );
        assert!(
            missing_err.message.starts_with("bus.group_not_found"),
            "{}",
            missing_err.message
        );
        group_detail_v1(&reader, inst.as_str(), "czytelnik".to_string(), visible)
            .await
            .expect("the readable topic's group stays visible");
    }

    /// Pausing or resuming a group needs the same double lock as moving its
    /// offset: `bus.admin` in the matrix AND the org Admin role. A user who
    /// holds every bus permission but not the org role is refused at the
    /// gate, before the service is reached.
    #[tokio::test]
    async fn pause_and_resume_require_the_org_admin_role() {
        let (_guard, db) = bus_fixture();
        let user_id = format!("u-pause-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &user_id, &["bus.read", "bus.write", "bus.admin"]);
        let org_admin = handler_ctx(db.clone(), org_context(&org_id, &user_id, &["org.admin"]));
        let operator = handler_ctx(db.clone(), org_context(&org_id, &user_id, &[]));
        let inst = fixture_instance_id();
        let topic = format!("pauza.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &org_admin,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        let svc = gate_read(&org_admin, inst.as_str())
            .expect("gate")
            .svc
            .clone();
        repository::bus_group_upsert(
            svc.local_db(),
            &repository::DbBusGroup {
                org_id: org_id.clone(),
                group_id: "operatorzy".to_string(),
                topic: topic.clone(),
                commit_mode: groups::CommitMode::Explicit.as_str().to_string(),
                paused: false,
                created_at_ms: 0,
                updated_at_ms: 0,
            },
        )
        .expect("group row");

        let pause = group_pause_v1(
            &operator,
            inst.as_str(),
            "operatorzy".to_string(),
            topic.clone(),
        )
        .await
        .expect_err("pause without the org Admin role");
        let resume = group_resume_v1(
            &operator,
            inst.as_str(),
            "operatorzy".to_string(),
            topic.clone(),
        )
        .await
        .expect_err("resume without the org Admin role");
        for err in [pause, resume] {
            assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
        }
        assert!(
            !repository::bus_group_get(svc.local_db(), &org_id, "operatorzy", &topic)
                .expect("group row")
                .expect("group row")
                .paused
        );

        // The org admin passes the gate. Whether the pause then lands
        // depends on the coordinator another test may have installed on
        // the shared instance, so only "not refused by the gate" is checked.
        if let Err(err) =
            group_pause_v1(&org_admin, inst.as_str(), "operatorzy".to_string(), topic).await
        {
            assert_ne!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
        }
    }

    /// The preview names the offset a "from a chosen time" reset would move
    /// to and moves nothing; a caller who may not read the topic is refused.
    #[tokio::test]
    async fn offset_for_timestamp_previews_the_reset_target_for_a_reader_only() {
        let (_guard, db) = bus_fixture();
        let (admin, reader, visible, hidden) = groups_with_a_reader_denied_one_topic(&db).await;
        let inst = fixture_instance_id();
        let base = bus::now_ms() - 60_000;
        publish_records(
            &admin,
            &visible,
            vec![
                ("a".to_string(), base),
                ("b".to_string(), base + 10_000),
                ("c".to_string(), base + 20_000),
            ],
        )
        .await;

        for (ts_ms, expected) in [(base - 1, 0), (base + 30_000, 3)] {
            match offset_for_timestamp_v1(&reader, inst.as_str(), visible.clone(), 0, ts_ms)
                .await
                .expect("preview")
            {
                BusPayload::OffsetForTimestampResponse { offset } => {
                    assert_eq!(offset, expected, "ts_ms={ts_ms}")
                }
                other => panic!("unexpected response: {other:?}"),
            }
        }
        let err = offset_for_timestamp_v1(&reader, inst.as_str(), hidden, 0, base)
            .await
            .expect_err("no preview of an unreadable topic");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
        let err = offset_for_timestamp_v1(&reader, inst.as_str(), visible, 7, base)
            .await
            .expect_err("partition out of range");
        assert!(err.message.contains("out of range"), "{}", err.message);
    }

    /// PLAN-UI review 5: no whole-instance history, and at most
    /// `LAG_HISTORY_MAX_SERIES` group series with `truncated` set.
    #[tokio::test]
    async fn lag_history_requires_a_filter_and_caps_the_series() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let err = lag_history_v1(&ctx, inst.as_str(), None, None, None)
            .await
            .expect_err("a whole-instance request is refused");
        assert!(err.message.contains("topic or a group"), "{}", err.message);

        let topic = format!("duzo.{}", uuid::Uuid::new_v4().simple());
        let samples: Vec<bus::lag_history::GroupSample> = (0..LAG_HISTORY_MAX_SERIES + 6)
            .map(|i| bus::lag_history::GroupSample {
                org_id: org_id.clone(),
                group_id: format!("g-{i:03}"),
                topic: topic.clone(),
                lag_total: 1,
                committed_total: 0,
            })
            .collect();
        let svc = gate_read(&ctx, inst.as_str()).expect("gate").svc.clone();
        bus::lag_history::record(svc.local_db(), bus::now_ms(), &samples, &[]).unwrap();
        match lag_history_v1(&ctx, inst.as_str(), Some(topic), None, None)
            .await
            .unwrap()
        {
            BusPayload::LagHistoryResponse {
                groups, truncated, ..
            } => {
                assert_eq!(groups.len(), LAG_HISTORY_MAX_SERIES);
                assert!(truncated);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// A manual leader transfer is part of the failover timeline and names
    /// who made it. Two instances of ONE org hosting the same topic name
    /// keep separate timelines, and rows of another org or without an
    /// instance never show up.
    #[tokio::test]
    async fn failover_timeline_is_per_instance_and_includes_manual_transfers() {
        let (_guard, db) = bus_fixture();
        let org_id = format!("org-{}", uuid::Uuid::new_v4());
        let actor = format!("u-{}", uuid::Uuid::new_v4());
        seed_user(&db, &actor, "Piotr Admin");
        let topic = format!("t.{}", uuid::Uuid::new_v4().simple());
        let (inst_a, inst_b) = ("tentabus-0000000a", "tentabus-0000000b");
        let audit = |action: &str, user: Option<&str>, details: String, node: &str| {
            repository::log_audit(
                &db,
                user,
                None,
                action,
                Some(&topic),
                Some(&details),
                None,
                Some(node),
            )
            .unwrap();
        };
        audit(
            BUS_LEADER_TRANSFER_AUDIT_ACTION,
            Some(&actor),
            format!(
                "instance_id={inst_a} org_id={org_id} partition=2 from_node=node-a \
                 from_epoch=4 target_node_id=node-b leader_epoch=5 duration_ms=12"
            ),
            "node-a",
        );
        audit(
            BUS_LEADER_TRANSFER_AUDIT_ACTION,
            Some(&actor),
            format!(
                "instance_id={inst_b} org_id={org_id} partition=2 from_node=node-a \
                 from_epoch=1 target_node_id=node-c leader_epoch=2 duration_ms=7"
            ),
            "node-a",
        );
        audit(
            BUS_FAILOVER_AUDIT_ACTION,
            None,
            format!(
                "instance_id={inst_b} org_id={org_id} partition=0 from_node=- from_epoch=0 \
                 to_epoch=1 duration_ms=40 reason=lease_expired"
            ),
            "node-d",
        );
        audit(
            BUS_LEADER_TRANSFER_AUDIT_ACTION,
            Some(&actor),
            format!(
                "instance_id={inst_a} org_id=org-inna partition=2 from_node=node-a \
                 from_epoch=4 target_node_id=node-x leader_epoch=5 duration_ms=12"
            ),
            "node-a",
        );
        audit(
            BUS_FAILOVER_AUDIT_ACTION,
            None,
            format!(
                "instance_id=- org_id={org_id} partition=0 from_node=- from_epoch=0 \
                 to_epoch=1 duration_ms=40 reason=lease_expired"
            ),
            "node-e",
        );

        let all = |_: &str| true;
        let events = failover_events_from_audit(&db, inst_a, &org_id, &all).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        let event = &events[0];
        assert_eq!(event.to_node, "node-b");
        assert_eq!(event.from_node.as_deref(), Some("node-a"));
        assert_eq!((event.from_epoch, event.to_epoch), (4, 5));
        assert_eq!(event.partition, 2);
        assert_eq!(event.duration_ms, 12);
        assert_eq!(event.reason, LEADER_TRANSFER_REASON);
        assert_eq!(event.actor_label.as_deref(), Some("Piotr Admin"));

        let events_b = failover_events_from_audit(&db, inst_b, &org_id, &all).unwrap();
        let mut to_nodes: Vec<&str> = events_b.iter().map(|e| e.to_node.as_str()).collect();
        to_nodes.sort();
        assert_eq!(to_nodes, vec!["node-c", "node-d"]);
        assert!(events_b
            .iter()
            .any(|e| e.to_node == "node-d" && e.actor_label.is_none()));
    }

    #[test]
    fn subject_labels_never_expose_an_email_address() {
        let mut labels = SubjectLabels::default();
        labels.users.insert(
            "u-1".to_string(),
            repository::UserNameRow {
                display_name: String::new(),
                username: "anna.k".to_string(),
                email: "anna@szpital.pl".to_string(),
            },
        );
        labels.users.insert(
            "u-2".to_string(),
            repository::UserNameRow {
                display_name: String::new(),
                username: String::new(),
                email: "tomasz@szpital.pl".to_string(),
            },
        );
        assert_eq!(labels.subject("user", "u-1").0.as_deref(), Some("anna.k"));
        assert_eq!(labels.subject("user", "u-2").0, None);
        assert_eq!(labels.actor("u-2"), None);
    }

    #[tokio::test]
    async fn leader_transfer_rejects_a_target_that_could_forge_audit_fields() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        for bad in ["node-b org_id=other", "node=b", "node\tb"] {
            let err = leader_transfer_v1(
                &ctx,
                fixture_instance_id().as_str(),
                "any.topic".to_string(),
                0,
                bad.to_string(),
            )
            .await
            .expect_err("must be rejected");
            assert!(
                err.message.contains("target_node_id"),
                "{bad}: {}",
                err.message
            );
        }
    }

    /// Leadership of a topic's partitions is administration of that topic: a
    /// topic ACL that denies its administration refuses the transfer before
    /// anything reaches the replication layer, and one that allows it gets
    /// that far.
    #[tokio::test]
    async fn leader_transfer_needs_administration_of_the_topic() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, admin_id) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("wyniki.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        let allowed =
            leader_transfer_v1(&ctx, inst.as_str(), topic.clone(), 0, "node-b".to_string())
                .await
                .expect_err("no replication in this fixture");
        assert!(
            !allowed.message.contains("bus.permission_denied"),
            "an allowed administrator must get past the topic check: {}",
            allowed.message
        );

        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            admin_id,
            "deny".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("acl set");
        let denied = leader_transfer_v1(&ctx, inst.as_str(), topic, 0, "node-b".to_string())
            .await
            .expect_err("denied administration");
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);
        assert!(
            denied.message.contains("bus.permission_denied"),
            "{}",
            denied.message
        );
    }

    /// Choosing which nodes hold a topic's copies is administration of that
    /// topic too: denied there, the reassignment never reaches the
    /// replication layer; allowed, it gets that far.
    #[tokio::test]
    async fn replica_reassign_needs_administration_of_the_topic() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, admin_id) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("wizyty.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");

        // Without a coordinator the call then stops at "replication
        // disabled"; with the one another test in this binary installs
        // (a one-way door) it succeeds. Either way it passed the topic check.
        if let Err(allowed) = replica_reassign_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            None,
            vec!["node-b".to_string()],
        )
        .await
        {
            assert!(
                !allowed.message.contains("bus.permission_denied"),
                "an allowed administrator must get past the topic check: {}",
                allowed.message
            );
        }

        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            admin_id,
            "deny".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("acl set");
        let denied =
            replica_reassign_v1(&ctx, inst.as_str(), topic, None, vec!["node-b".to_string()])
                .await
                .expect_err("denied administration");
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);
        assert!(
            denied.message.contains("bus.permission_denied"),
            "{}",
            denied.message
        );
    }

    /// The RF=1 node-wide replica view answers a caller refused reading one
    /// topic: that topic's offsets are left out, while the node still counts
    /// its partitions among the ones it leads. Run from
    /// `replica_dispatch_rf1_fallback_then_coordinator_path` before it
    /// installs a coordinator, for the reason given there.
    async fn rf1_replica_list_leaves_out_a_topic_the_caller_may_not_read(db: &DbPool) {
        let (ctx, _org_id, admin_id) = admin_session(db);
        let inst = fixture_instance_id();
        let open = format!("wizyty.{}", uuid::Uuid::new_v4().simple());
        let closed = format!("faktury.{}", uuid::Uuid::new_v4().simple());
        for (name, partitions) in [(&open, 1u32), (&closed, 2u32)] {
            topic_create_v1(
                &ctx,
                inst.as_str(),
                name.clone(),
                BusTopicOptionsWire {
                    partitions: Some(partitions),
                    ..Default::default()
                },
            )
            .await
            .expect("topic create");
        }
        acl_set_v1(
            &ctx,
            inst.as_str(),
            closed.clone(),
            "user".to_string(),
            admin_id,
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("acl set");

        let BusPayload::ReplicaListResponse {
            nodes, partitions, ..
        } = replica_list_v1(&ctx, inst.as_str(), None)
            .await
            .expect("the node-wide view answers")
        else {
            panic!("expected ReplicaListResponse");
        };
        assert_eq!(partitions.len(), 1, "only the readable topic's partition");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].leader_count, 3);

        let refused = replica_list_v1(&ctx, inst.as_str(), Some(closed))
            .await
            .expect_err("asking for the refused topic itself stays refused");
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    }

    /// plan-app-platform §4.3's enforcement test (modelled on `ml_studio.
    /// rs::every_ml_handler_body_calls_a_matrix_gate`): every `BusPayload::
    /// …Request` variant `bus_dispatch`'s match table routes to a `_v1`
    /// handler whose OWN body calls `gate_read`/`gate_write`/`gate_admin`
    /// - checked against the SOURCE, not a hand-maintained parallel table
    /// (the §4.3 table in the plan is documentation, not what this test
    /// reads), so a new variant/handler added later without a gate call
    /// fails this test instead of silently shipping ungated.
    #[test]
    fn every_bus_variant_arm_calls_a_gate() {
        let source = include_str!("bus.rs");

        // Part 1: every `_v1` fn definition's own body must contain at
        // least one of the three gate calls.
        let mut gated_handlers = std::collections::HashSet::new();
        let mut ungated_handlers = Vec::new();
        let mut pos: usize;
        let mut total = 0u32;
        // The bridge handlers live in `bus_bridge.rs`, behind `gate_bridge`.
        for handlers in [source, include_str!("bus_bridge.rs")] {
            pos = 0;
            while let Some((name, body, end)) = scan_next_v1_handler(handlers, pos) {
                total += 1;
                if ["gate_read(", "gate_write(", "gate_admin(", "gate_bridge("]
                    .iter()
                    .any(|g| body.contains(g))
                {
                    gated_handlers.insert(name.to_string());
                } else {
                    ungated_handlers.push(name.to_string());
                }
                pos = end;
            }
        }
        assert!(
            ungated_handlers.is_empty(),
            "_v1 handlers with no gate_read/gate_write/gate_admin call in their own body: \
             {ungated_handlers:?}"
        );
        assert!(
            total >= 30,
            "suspiciously few _v1 handlers found ({total}) - the scan itself may be broken"
        );

        // Part 2: every `_v1(` CALL inside `bus_dispatch`'s own match body
        // must name a handler Part 1 found gated - proves the match table
        // does not route a variant to something ungated or nonexistent.
        let dispatch_start = source
            .find("pub async fn bus_dispatch(")
            .expect("bus_dispatch must exist");
        let dispatch_rest = &source[dispatch_start..];
        let dispatch_body = &dispatch_rest[..dispatch_rest
            .find("\nmacro_rules! register_bus_variant")
            .expect("bus_dispatch must be followed by register_bus_variant!")];

        let mut called = std::collections::HashSet::new();
        let mut cur = 0usize;
        while let Some(rel) = dispatch_body[cur..].find("_v1(") {
            let call_end = cur + rel + "_v1(".len() - 1; // index of the '('
            let mut start = call_end;
            let bytes = dispatch_body.as_bytes();
            while start > 0
                && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_')
            {
                start -= 1;
            }
            called.insert(dispatch_body[start..call_end].to_string());
            cur = call_end + 1;
        }
        assert!(
            !called.is_empty(),
            "scan found no `_v1(` calls inside bus_dispatch - the scan itself may be broken"
        );
        for name in &called {
            assert!(
                gated_handlers.contains(name),
                "bus_dispatch calls '{name}', which either is not a _v1 handler this scan \
                 found, or has no gate call in its own body"
            );
        }
    }

    /// A topic's description and author reach the wire: the author as the
    /// creating session's user with that user's name, the description as
    /// given, changed and cleared by `TopicUpdate`; an over-long one is
    /// refused at the boundary and changes nothing.
    #[tokio::test]
    async fn topics_carry_their_description_and_their_authors_name() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, user_id) = admin_session(&db);
        seed_user(&db, &user_id, "Anna Kowalska");
        let inst = fixture_instance_id();
        let topic = format!("rtg.{}", uuid::Uuid::new_v4().simple());
        let describe = |text: &str| BusTopicOptionsWire {
            description: Some(text.to_string()),
            ..Default::default()
        };
        match topic_create_v1(&ctx, inst.as_str(), topic.clone(), describe("Wyniki RTG"))
            .await
            .expect("topic create")
        {
            BusPayload::TopicCreateResponse { topic: cfg } => {
                assert_eq!(cfg.description, "Wyniki RTG");
                assert_eq!(cfg.created_by.as_deref(), Some(user_id.as_str()));
                assert_eq!(cfg.created_by_label.as_deref(), Some("Anna Kowalska"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        assert!(topic_update_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            describe(&"x".repeat(501))
        )
        .await
        .is_err());
        match topic_update_v1(&ctx, inst.as_str(), topic.clone(), describe(""))
            .await
            .expect("topic update")
        {
            BusPayload::TopicUpdateResponse { topic: cfg } => {
                assert_eq!(cfg.description, "");
                assert_eq!(cfg.created_by_label.as_deref(), Some("Anna Kowalska"));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        topic_update_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            describe("Wyniki RTG i USG"),
        )
        .await
        .expect("topic update");
        match topic_detail_v1(&ctx, inst.as_str(), topic.clone())
            .await
            .unwrap()
        {
            BusPayload::TopicDetailResponse { topic: cfg, .. } => {
                assert_eq!(cfg.description, "Wyniki RTG i USG");
                assert_eq!(cfg.created_by_label.as_deref(), Some("Anna Kowalska"));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// `SchemaDelete` with a version and `deprecate_only` deprecates that
    /// version: nothing is removed, the version list says when, and the audit
    /// row names the version.
    #[tokio::test]
    async fn deprecating_one_schema_version_is_listed_and_audited_with_its_number() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _user_id) = admin_session(&db);
        let inst = fixture_instance_id();
        let subject = format!("wizyta-{}", uuid::Uuid::new_v4().simple());
        for text in [
            r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#,
            r#"{"type":"object","properties":{"id":{"type":"string"},"note":{"type":"string"}},"required":["id"]}"#,
        ] {
            schema_register_v1(
                &ctx,
                inst.as_str(),
                subject.clone(),
                "json_schema".to_string(),
                text.to_string(),
                None,
            )
            .await
            .expect("register");
        }
        match schema_delete_v1(&ctx, inst.as_str(), subject.clone(), Some(1), true)
            .await
            .expect("deprecate v1")
        {
            BusPayload::SchemaDeleteResponse {
                removed_versions,
                deprecated,
            } => {
                assert!(removed_versions.is_empty());
                assert!(deprecated);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        match schema_version_list_v1(&ctx, inst.as_str(), subject.clone())
            .await
            .unwrap()
        {
            BusPayload::SchemaVersionListResponse { versions } => {
                let state: Vec<(u32, bool)> = versions
                    .iter()
                    .map(|v| (v.version, v.deprecated_at_ms.is_some()))
                    .collect();
                assert_eq!(state, vec![(1, true), (2, false)]);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        let rows = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.schema.deprecate".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .expect("list audit logs");
        let row = rows
            .iter()
            .find(|r| r.resource.as_deref() == Some(subject.as_str()))
            .expect("a bus.schema.deprecate row for the subject");
        assert_eq!(row.details.as_deref(), Some("deprecated=true version=1"));
    }

    fn directory_entries(payload: BusPayload) -> (Vec<BusSubjectWire>, bool) {
        match payload {
            BusPayload::SubjectDirectoryResponse { entries, truncated } => (entries, truncated),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// B3: the user and group directory answers for the caller's
    /// organization only - an active member of another organization, an
    /// inactive member and a group with no member here are absent, a group's
    /// count is its members here - labels never carry an e-mail address, and
    /// the query matches a label case-insensitively (Polish letters too).
    #[tokio::test]
    async fn subject_directory_lists_only_the_callers_organization() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let other_org = format!("{org_id}-other");
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (anna, lukasz, inactive, stranger) = (
            format!("anna-{tag}"),
            format!("lukasz-{tag}"),
            format!("inactive-{tag}"),
            format!("stranger-{tag}"),
        );
        seed_user(&db, &anna, "");
        seed_user(&db, &lukasz, &format!("Łukasz Nowak {tag}"));
        seed_user(&db, &inactive, &format!("Nieaktywny {tag}"));
        seed_user(&db, &stranger, &format!("Obcy {tag}"));
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "UPDATE user_accounts SET email = 'anna@szpital.pl' WHERE id = '{anna}'; \
                 UPDATE user_accounts SET is_active = 0 WHERE id = '{inactive}'; \
                 INSERT INTO user_groups (id, name) VALUES ('ga-{tag}', 'Lekarze {tag}'); \
                 INSERT INTO user_groups (id, name) VALUES ('gb-{tag}', 'Obca grupa {tag}'); \
                 INSERT INTO group_members VALUES ('ga-{tag}', '{lukasz}'); \
                 INSERT INTO group_members VALUES ('ga-{tag}', '{stranger}'); \
                 INSERT INTO group_members VALUES ('gb-{tag}', '{stranger}');"
            ))
            .unwrap();
        for user in [&anna, &lukasz, &inactive] {
            seed_org_member(&db, &org_id, user);
        }
        seed_org_member(&db, &other_org, &stranger);

        let (users, truncated) = directory_entries(
            subject_directory_v1(&ctx, inst.as_str(), "user".to_string(), String::new())
                .await
                .expect("user directory"),
        );
        assert!(!truncated);
        let mut ids: Vec<&str> = users.iter().map(|e| e.subject_id.as_str()).collect();
        ids.sort();
        let mut expected = vec![anna.as_str(), lukasz.as_str()];
        expected.sort();
        // The admin session's own user has no account row here, so the
        // organization holds exactly the two active members seeded above.
        assert_eq!(ids, expected);
        let anna_row = users.iter().find(|e| e.subject_id == anna).unwrap();
        assert_eq!(anna_row.label, format!("login-{anna}"));
        assert!(users.iter().all(|e| !e.label.contains('@')));
        assert!(users
            .iter()
            .all(|e| e.subject_type == "user" && e.member_count.is_none()));

        let (found, _) = directory_entries(
            subject_directory_v1(
                &ctx,
                inst.as_str(),
                "user".to_string(),
                "  łUKASZ ".to_string(),
            )
            .await
            .expect("query"),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].subject_id, lukasz);

        let (groups, _) = directory_entries(
            subject_directory_v1(&ctx, inst.as_str(), "group".to_string(), tag.clone())
                .await
                .expect("group directory"),
        );
        assert_eq!(groups.len(), 1, "a group with no member here is not listed");
        assert_eq!(groups[0].subject_id, format!("ga-{tag}"));
        assert_eq!(groups[0].member_count, Some(1));
        assert_eq!(groups[0].subject_type, "group");
    }

    /// The directory is bounded, ordered by label, and says when more
    /// matched than it returned.
    #[tokio::test]
    async fn subject_directory_is_bounded_and_ordered() {
        let (_guard, db) = bus_fixture();
        let (ctx, org_id, _) = admin_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        for i in 0..(SUBJECT_DIRECTORY_MAX_ENTRIES + 3) {
            let id = format!("p{i:03}-{tag}");
            seed_user(&db, &id, &format!("Osoba {i:03} {tag}"));
            seed_org_member(&db, &org_id, &id);
        }
        let (entries, truncated) = directory_entries(
            subject_directory_v1(
                &ctx,
                fixture_instance_id().as_str(),
                "user".to_string(),
                tag.clone(),
            )
            .await
            .expect("directory"),
        );
        assert!(truncated);
        assert_eq!(entries.len(), SUBJECT_DIRECTORY_MAX_ENTRIES);
        assert_eq!(entries[0].label, format!("Osoba 000 {tag}"));
        assert!(entries.windows(2).all(|w| w[0].label < w[1].label));
    }

    /// Addons: only enabled wasm addons that declare a bus host permission
    /// AND hold `bus.read`/`bus.write` in THIS instance's matrix - the ones a
    /// topic rule can actually apply to.
    #[tokio::test]
    async fn subject_directory_lists_addons_granted_on_this_instance() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let granted = format!("granted-{tag}");
        let ungranted = format!("ungranted-{tag}");
        let undeclared = format!("undeclared-{tag}");
        let disabled = format!("disabled-{tag}");
        let other_instance = format!("other-instance-{tag}");
        for (id, label) in [
            (&granted, format!("Asystent lekarza {tag}")),
            (&ungranted, format!("Bez prawa {tag}")),
            (&disabled, format!("Wyłączony {tag}")),
            (&other_instance, format!("Inna instancja {tag}")),
        ] {
            seed_bus_addon(&db, id, &label);
        }
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO addons (addon_id, name, version, display_name) \
                     VALUES ('{undeclared}', '{undeclared}', '1.0.0', 'Bez busa {tag}'); \
                 UPDATE addons SET is_enabled = 0 WHERE addon_id = '{disabled}';"
            ))
            .unwrap();
        for (addon, instance, perm) in [
            (&granted, inst.as_str(), "bus.read"),
            (&undeclared, inst.as_str(), "bus.write"),
            (&disabled, inst.as_str(), "bus.read"),
            (&other_instance, "tentabus-0000ffff", "bus.read"),
        ] {
            repository::upsert_permission(&db, instance, "user", addon, perm, "allow", None)
                .unwrap();
        }
        let checker = shared_checker(&db);
        checker.refresh_addon(inst.as_str());
        checker.refresh_addon("tentabus-0000ffff");

        let (entries, _) = directory_entries(
            subject_directory_v1(&ctx, inst.as_str(), "addon".to_string(), tag.clone())
                .await
                .expect("addon directory"),
        );
        assert_eq!(
            entries,
            vec![BusSubjectWire {
                subject_type: "addon".to_string(),
                subject_id: granted,
                label: format!("Asystent lekarza {tag}"),
                member_count: None,
                bridge_name: None,
            }]
        );
    }

    /// The directory is admin tier: the org Admin role is required on top of
    /// `bus.admin`, and an unknown kind or an oversized query is refused.
    #[tokio::test]
    async fn subject_directory_requires_the_admin_tier() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let user_id = format!("u-dir-{}", uuid::Uuid::new_v4());
        let org_id = seed_membership(&db, &user_id, "org_admin");
        let ctx = handler_ctx(db.clone(), org_context(&org_id, &user_id, &[]));
        let err = subject_directory_v1(&ctx, inst.as_str(), "user".to_string(), String::new())
            .await
            .expect_err("no org Admin role");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        let reader = format!("u-dir-r-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &reader, &["bus.read"]);
        let ctx = handler_ctx(db.clone(), org_context(&org_id, &reader, &["org.admin"]));
        let err = subject_directory_v1(&ctx, inst.as_str(), "user".to_string(), String::new())
            .await
            .expect_err("no bus.admin");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        let (ctx, _, _) = admin_session(&db);
        let err = subject_directory_v1(&ctx, inst.as_str(), "robot".to_string(), String::new())
            .await
            .expect_err("unknown kind");
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
        let err = subject_directory_v1(
            &ctx,
            inst.as_str(),
            "user".to_string(),
            "x".repeat(SUBJECT_DIRECTORY_QUERY_MAX_CHARS + 1),
        )
        .await
        .expect_err("oversized query");
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
    }

    /// `AclSet` takes an addon subject (and still refuses an unknown type).
    #[tokio::test]
    async fn acl_set_accepts_an_addon_subject() {
        let (_guard, db) = bus_fixture();
        let (ctx, _org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let topic = format!("zlecenia.{}", uuid::Uuid::new_v4().simple());
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "addon".to_string(),
            "asystent".to_string(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("an addon subject");
        let err = acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "robot".to_string(),
            "r2".to_string(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect_err("an unknown subject type");
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );

        // A `'user'` row naming an installed addon would never admit it -
        // refused with the kind to use; clearing one stays possible.
        let addon_id = format!("asystent-{}", uuid::Uuid::new_v4().simple());
        seed_bus_addon(&db, &addon_id, "Asystent");
        let err = acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            addon_id.clone(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect_err("a user row naming an addon");
        assert!(
            err.message.starts_with("bus.subject_is_addon"),
            "{}",
            err.message
        );
        assert!(err.message.contains("'addon'"), "{}", err.message);
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            addon_id,
            "clear".to_string(),
            "read".to_string(),
        )
        .await
        .expect("clearing a stand-in row stays possible");
        // A stored id outside the write charset (replicated, or written
        // before ids were checked) can still be cleared.
        repository::resource_permissions::set_topic_rule(
            &db,
            &crate::services::bus_authorizer::topic_acl_resource_id(
                inst.as_str(),
                &ctx.org_context.as_ref().unwrap().org_id,
                &topic,
            ),
            "user",
            "legacy id",
            "read",
            "deny",
        )
        .unwrap();
        acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            "legacy id".to_string(),
            "clear".to_string(),
            "read".to_string(),
        )
        .await
        .expect("any stored id can be cleared");
        let err = acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            String::new(),
            "clear".to_string(),
            "read".to_string(),
        )
        .await
        .expect_err("an empty id");
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
        let err = acl_set_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            "user".to_string(),
            "x action=admin".to_string(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect_err("an id shaped to forge an audit field");
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
        match acl_list_v1(&ctx, inst.as_str(), topic).await.unwrap() {
            BusPayload::AclListResponse { entries } => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].subject_type, "addon");
                assert_eq!(entries[0].subject_id, "asystent");
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    struct PreviewFixture {
        ctx: HandlerContext,
        org_id: String,
        topic: String,
        member: String,
        own_rule: String,
        group: String,
    }

    /// A JSON topic holding one record `{id, name, pesel}` and read rules for
    /// everyone (`id`), a group (`id`, `name`), a user of that group without a
    /// rule of its own, a user with its own rule (all three fields) and an
    /// addon (`id`, `pesel`).
    async fn preview_fixture(db: &DbPool) -> PreviewFixture {
        let (ctx, org_id, _) = admin_session(db);
        let inst = fixture_instance_id();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("wyniki.{tag}");
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                content_type: Some("application/json".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        publish_records(
            &ctx,
            &topic,
            vec![(
                r#"{"id":"b-1","name":"Anna Kowalska","pesel":"90010112345"}"#.to_string(),
                1_000,
            )],
        )
        .await;
        let (member, own_rule, group) =
            (format!("m-{tag}"), format!("o-{tag}"), format!("g-{tag}"));
        seed_user(db, &member, "Członek grupy");
        seed_user(db, &own_rule, "Własna zasada");
        seed_org_member(db, &org_id, &member);
        seed_org_member(db, &org_id, &own_rule);
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO user_groups (id, name) VALUES ('{group}', 'Pielęgniarki {tag}'); \
                 INSERT INTO group_members VALUES ('{group}', '{member}'); \
                 INSERT INTO group_members VALUES ('{group}', '{own_rule}');"
            ))
            .unwrap();
        // The caller reads through the topic-wide rule too unless it has its
        // own: a preview never shows it more than that, so the fixture's
        // administrator gets a rule showing every field.
        let caller = ctx.org_context.as_ref().unwrap().user_id.clone();
        for (subject_type, subject_id, fields) in [
            ("user", caller, vec!["id", "name", "pesel"]),
            ("any", "*".to_string(), vec!["id"]),
            ("group", group.clone(), vec!["id", "name"]),
            ("user", own_rule.clone(), vec!["id", "name", "pesel"]),
            ("addon", "asystent".to_string(), vec!["id", "pesel"]),
        ] {
            field_policy_set_v1(
                &ctx,
                inst.as_str(),
                topic.clone(),
                subject_type.to_string(),
                subject_id,
                "read".to_string(),
                fields.into_iter().map(str::to_string).collect(),
                vec![],
                Some(vec![]),
                Some(vec![]),
                None,
                false,
            )
            .await
            .expect("field policy set");
        }
        PreviewFixture {
            ctx,
            org_id,
            topic,
            member,
            own_rule,
            group,
        }
    }

    async fn preview(
        f: &PreviewFixture,
        subject_type: &str,
        subject_id: &str,
    ) -> Result<(serde_json::Value, Vec<(String, String)>, bool), ProtocolError> {
        preview_with_key_flag(f, subject_type, subject_id)
            .await
            .map(|(payload, applied, limited, _)| (payload, applied, limited))
    }

    /// `preview` and the `hash_key_missing` flag of the answer.
    async fn preview_with_key_flag(
        f: &PreviewFixture,
        subject_type: &str,
        subject_id: &str,
    ) -> Result<(serde_json::Value, Vec<(String, String)>, bool, bool), ProtocolError> {
        match field_policy_preview_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            0,
            0,
            subject_type.to_string(),
            subject_id.to_string(),
        )
        .await?
        {
            BusPayload::FieldPolicyPreviewResponse {
                record,
                applied,
                limited_by_caller,
                hash_key_missing,
            } => {
                assert_eq!((record.partition, record.offset), (0, 0));
                Ok((
                    serde_json::from_slice(&record.payload_preview).expect("json payload"),
                    applied.into_iter().map(|a| (a.field, a.action)).collect(),
                    limited_by_caller,
                    hash_key_missing,
                ))
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    fn actions(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(f, a)| (f.to_string(), a.to_string()))
            .collect()
    }

    /// B3 "how does … see it": each subject gets the rule a real read by it
    /// would resolve - its own, else (for a user) its group's, else the
    /// topic-wide one - and `applied` names what that rule does per field.
    #[tokio::test]
    async fn field_policy_preview_applies_the_subjects_effective_rule() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;

        let (payload, applied, limited) = preview(&f, "any", "*").await.unwrap();
        assert_eq!(payload, serde_json::json!({"id": "b-1"}));
        assert_eq!(
            applied,
            actions(&[("id", "show"), ("name", "hide"), ("pesel", "hide")])
        );
        assert!(!limited);

        let group_view = preview(&f, "group", &f.group).await.unwrap();
        assert_eq!(
            group_view.0,
            serde_json::json!({"id": "b-1", "name": "Anna Kowalska"})
        );
        assert_eq!(
            group_view.1,
            actions(&[("id", "show"), ("name", "show"), ("pesel", "hide")])
        );
        // A member without a rule of its own reads through its group - the
        // group wins over the topic-wide rule.
        assert_eq!(preview(&f, "user", &f.member).await.unwrap(), group_view);

        // A user's own rule wins over its group's.
        let (payload, applied, _) = preview(&f, "user", &f.own_rule).await.unwrap();
        assert_eq!(
            payload,
            serde_json::json!({"id": "b-1", "name": "Anna Kowalska", "pesel": "90010112345"})
        );
        assert!(applied.iter().all(|(_, a)| a == "show"));

        let (payload, _, _) = preview(&f, "addon", "asystent").await.unwrap();
        assert_eq!(
            payload,
            serde_json::json!({"id": "b-1", "pesel": "90010112345"})
        );
        // An addon without a rule reads the topic-wide one.
        let (payload, _, _) = preview(&f, "addon", "inny").await.unwrap();
        assert_eq!(payload, serde_json::json!({"id": "b-1"}));

        let rows = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.field_policy.preview".to_string()),
                ..Default::default()
            },
            0,
            500,
        )
        .expect("audit");
        let ours: Vec<_> = rows
            .iter()
            .filter(|r| r.resource.as_deref() == Some(f.topic.as_str()))
            .collect();
        assert_eq!(ours.len(), 6);
        assert!(ours.iter().all(|r| {
            let details = r.details.as_deref().unwrap_or_default();
            details.contains("partition=0 offset=0")
                && !details.contains("Anna")
                && !details.contains("90010112345")
        }));
    }

    /// A general key (a bridge's) previews through its own rule, else the
    /// topic-wide one; a key that is not a general key is not found.
    #[tokio::test]
    async fn field_policy_preview_of_a_general_key_uses_its_own_rule_else_the_topic_wide_one() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let key = repository::create_api_key(
            &db,
            &"cd".repeat(32),
            "sk-...x",
            "Mostek: plant",
            "general",
            None,
            60,
        )
        .unwrap()
        .1;
        let (payload, _, _) = preview(&f, "api_key", &key).await.unwrap();
        assert_eq!(payload, serde_json::json!({"id": "b-1"}), "the topic-wide rule");
        field_policies::set_policy(
            &db,
            fixture_instance_id().as_str(),
            &f.org_id,
            &f.topic,
            "api_key",
            &key,
            field_policies::Direction::Read,
            &["id", "name"].iter().map(|s| s.to_string()).collect(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();
        let (payload, applied, _) = preview(&f, "api_key", &key).await.unwrap();
        assert_eq!(payload, serde_json::json!({"id": "b-1", "name": "Anna Kowalska"}));
        assert_eq!(applied, actions(&[("id", "show"), ("name", "show"), ("pesel", "hide")]));
        let user_key = repository::create_api_key(
            &db,
            &"ef".repeat(32),
            "sk-...y",
            "user key",
            "user",
            Some("u-1"),
            60,
        )
        .unwrap()
        .1;
        let err = preview(&f, "api_key", &user_key).await.unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
    }

    /// The preview never shows the caller more than the caller may read: with
    /// a rule of its own that hides `pesel`, the caller's preview of a subject
    /// who sees `pesel` carries neither the value nor the field name, and says
    /// the view is narrowed.
    #[tokio::test]
    async fn field_policy_preview_never_exceeds_the_callers_own_view() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let caller = f.ctx.org_context.as_ref().unwrap().user_id.clone();
        field_policy_set_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            "user".to_string(),
            caller,
            "read".to_string(),
            vec!["id".to_string(), "name".to_string()],
            vec![],
            Some(vec![]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .expect("caller's own rule");

        let (payload, applied, limited) = preview(&f, "user", &f.own_rule).await.unwrap();
        assert_eq!(
            payload,
            serde_json::json!({"id": "b-1", "name": "Anna Kowalska"})
        );
        assert_eq!(applied, actions(&[("id", "show"), ("name", "show")]));
        assert!(limited);
        let (_, _, limited) = preview(&f, "any", "*").await.unwrap();
        assert!(
            !limited,
            "the topic-wide rule shows nothing the caller cannot read"
        );
    }

    async fn set_rule(
        f: &PreviewFixture,
        subject_type: &str,
        subject_id: &str,
        fields: &[&str],
        masked: &[&str],
        hashed: &[&str],
    ) -> Result<BusPayload, ProtocolError> {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        field_policy_set_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            subject_type.to_string(),
            subject_id.to_string(),
            "read".to_string(),
            names(fields),
            vec![],
            Some(names(masked)),
            Some(names(hashed)),
            None,
            false,
        )
        .await
    }

    fn org_key_hash(org_id: &str, value: &str) -> String {
        bus::instance(&fixture_instance_id())
            .expect("fixture instance")
            .field_hash_keys()
            .get_or_create(org_id)
            .expect("org key")
            .hash_hex(value.as_bytes())
    }

    /// F4 B7: the preview applies the subject's mask and hash exactly as a
    /// real read would, and names them in `applied`.
    #[tokio::test]
    async fn field_policy_preview_shows_masked_and_hashed_fields() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &["pesel"],
            &["name"],
        )
        .await
        .expect("group rule");

        let (payload, applied, limited) = preview(&f, "group", &f.group).await.unwrap();
        assert_eq!(
            payload,
            serde_json::json!({
                "id": "b-1",
                "name": org_key_hash(&f.org_id, "Anna Kowalska"),
                "pesel": "********345",
            })
        );
        assert_eq!(
            applied,
            actions(&[("id", "show"), ("name", "hash"), ("pesel", "mask")])
        );
        assert!(!limited);
        // A member of the group reads through that rule.
        assert_eq!(preview(&f, "user", &f.member).await.unwrap().0, payload);
    }

    /// The preview still never exceeds the caller: a field the caller reads
    /// masked is not shown clear to a subject whose rule shows it, and the view
    /// is flagged as narrowed - but equal forms, and forms a caller reads clear,
    /// do not flag it.
    #[tokio::test]
    async fn field_policy_preview_is_limited_by_the_callers_mask_and_hash() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let caller = f.ctx.org_context.as_ref().unwrap().user_id.clone();
        set_rule(
            &f,
            "user",
            &caller,
            &["id", "name", "pesel"],
            &["pesel"],
            &["name"],
        )
        .await
        .expect("caller's own rule");

        // The subject sees every field clear, the caller only masked/hashed.
        let (payload, applied, limited) = preview(&f, "user", &f.own_rule).await.unwrap();
        assert_eq!(
            payload,
            serde_json::json!({
                "id": "b-1",
                "name": org_key_hash(&f.org_id, "Anna Kowalska"),
                "pesel": "********345",
            }),
            "never more than the caller reads"
        );
        // `applied` names what the payload shows, not what the subject's rule alone says.
        assert_eq!(
            applied,
            actions(&[("id", "show"), ("name", "hash"), ("pesel", "mask")])
        );
        assert!(limited);

        // The same forms as the caller's: not limited, and the caller's own
        // hash and mask ARE the subject's value - never hashed or masked a
        // second time (a hash of a hash matches no hash anywhere).
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &["pesel"],
            &["name"],
        )
        .await
        .unwrap();
        let (payload, applied, limited) = preview(&f, "group", &f.group).await.unwrap();
        assert!(!limited);
        assert_eq!(
            payload,
            serde_json::json!({
                "id": "b-1",
                "name": org_key_hash(&f.org_id, "Anna Kowalska"),
                "pesel": "********345",
            }),
            "one hash of the name, as a real read returns it"
        );
        assert_eq!(
            applied,
            actions(&[("id", "show"), ("name", "hash"), ("pesel", "mask")])
        );
        // A hash where the caller reads a mask: a hash of a mask is no hash,
        // so the mask stays and the view is flagged.
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &[],
            &["name", "pesel"],
        )
        .await
        .unwrap();
        let (payload, _, limited) = preview(&f, "group", &f.group).await.unwrap();
        assert!(limited);
        assert_eq!(payload["pesel"], "********345", "not a hash of the mask");
        assert_eq!(payload["name"], org_key_hash(&f.org_id, "Anna Kowalska"));
        // A mask where the caller reads a hash: the hash stays, not a mask of it.
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &["name", "pesel"],
            &[],
        )
        .await
        .unwrap();
        let (payload, _, limited) = preview(&f, "group", &f.group).await.unwrap();
        assert!(limited);
        assert_eq!(payload["name"], org_key_hash(&f.org_id, "Anna Kowalska"));
        assert_eq!(payload["pesel"], "********345");
        // A subject that sees less than the caller is never limited by it.
        set_rule(&f, "group", &f.group, &["id"], &[], &[])
            .await
            .unwrap();
        assert!(!preview(&f, "group", &f.group).await.unwrap().2);
    }

    /// F4 B6: a Protobuf topic, one record `a=5, b="bee", c="sea"`, and the
    /// caller's own read rule for `a`/`b`, so every subject is narrowed by it.
    async fn binary_fixture(db: &DbPool) -> PreviewFixture {
        let (ctx, org_id, _) = admin_session(db);
        let inst = fixture_instance_id();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let subject = format!("rec.{tag}.proto");
        let topic = format!("bytes.{tag}");
        let text = "syntax = \"proto3\"; message X { int32 a = 1; string b = 2; string c = 3; }";
        schema_registry::registry::register(
            &ctx.state.db,
            inst.as_str(),
            &org_id,
            &subject,
            schema_registry::SchemaType::Protobuf,
            text,
            Some(schema_registry::Compatibility::None),
            None,
        )
        .expect("register");
        topic_create_v1(
            &ctx,
            inst.as_str(),
            topic.clone(),
            BusTopicOptionsWire {
                content_type: Some("application/octet-stream".to_string()),
                schema_id: Some(subject),
                validation: Some("dlq".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("topic create");
        let payload = [
            vec![0x08, 5],
            vec![0x12, 3],
            b"bee".to_vec(),
            vec![0x1a, 3],
            b"sea".to_vec(),
        ]
        .concat();
        let g = gate_read(&ctx, inst.as_str()).expect("gate");
        let (svc, bctx, t) = (g.svc.clone(), bus_ctx(&g), topic.clone());
        tokio::task::spawn_blocking(move || {
            svc.local_partition(&bctx, &t, 0)
                .expect("partition")
                .open_leader_writes();
            svc.publish(
                &bctx,
                &t,
                bus::PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![bus::PublishRecord {
                        key: None,
                        headers: vec![],
                        payload: Bytes::from(payload),
                        timestamp_ms: 1_000,
                        schema_id: 0,
                        seq: None,
                    }],
                },
            )
            .expect("publish");
        })
        .await
        .unwrap();
        let caller = ctx.org_context.as_ref().unwrap().user_id.clone();
        let f = PreviewFixture {
            ctx,
            org_id,
            topic,
            member: String::new(),
            own_rule: format!("o-{tag}"),
            group: format!("g-{tag}"),
        };
        seed_user(db, &f.own_rule, "Własna zasada");
        seed_org_member(db, &f.org_id, &f.own_rule);
        set_rule(&f, "user", &caller, &["a", "b"], &[], &[])
            .await
            .expect("caller rule");
        f
    }

    #[tokio::test]
    async fn field_policy_binary_topic_rules_name_pattern_fields_and_refuse_masks_and_foreign_names(
    ) {
        let (_guard, db) = bus_fixture();
        let f = binary_fixture(&db).await;
        let refusal = |err: ProtocolError| {
            assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{}", err.message);
            err.message
        };
        let own = f.own_rule.clone();
        assert!(refusal(
            set_rule(&f, "user", &own, &["a", "zzz"], &[], &[])
                .await
                .unwrap_err()
        )
        .contains(field_policies::FIELD_NOT_IN_PATTERN));
        assert!(refusal(
            set_rule(&f, "user", &own, &["a"], &["a"], &[])
                .await
                .unwrap_err()
        )
        .contains(field_policies::BINARY_TOPIC_NO_MASK_HASH));
        set_rule(&f, "user", &own, &["a", "c"], &[], &[])
            .await
            .expect("fields of the pattern");
    }

    #[tokio::test]
    async fn field_policy_binary_preview_shows_what_the_subject_and_the_caller_both_see() {
        let (_guard, db) = bus_fixture();
        let f = binary_fixture(&db).await;
        let own = f.own_rule.clone();
        set_rule(&f, "user", &own, &["a", "c"], &[], &[])
            .await
            .unwrap();
        let answer = field_policy_preview_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            0,
            0,
            "user".to_string(),
            own.clone(),
        )
        .await
        .unwrap();
        let BusPayload::FieldPolicyPreviewResponse {
            record,
            applied,
            limited_by_caller,
            hash_key_missing,
        } = answer
        else {
            panic!("unexpected response");
        };
        // The subject shows a and c, the caller a and b: only a is in both.
        assert_eq!(record.payload_preview, vec![0x08, 5]);
        assert_ne!(record.schema_ref_id, 0);
        assert!(limited_by_caller, "the caller hides c from itself");
        assert!(!hash_key_missing);
        let mut applied: Vec<(String, String)> =
            applied.into_iter().map(|a| (a.field, a.action)).collect();
        applied.sort();
        assert_eq!(
            applied,
            vec![
                ("a".to_string(), "show".to_string()),
                ("b".to_string(), "hide".to_string()),
            ],
            "`c` is hidden from the caller itself: the record is not said to set it"
        );
    }

    #[tokio::test]
    async fn field_policy_binary_preview_as_the_caller_itself_still_reports_the_limit() {
        let (_guard, db) = bus_fixture();
        let f = binary_fixture(&db).await;
        let caller = f.ctx.org_context.as_ref().unwrap().user_id.clone();
        seed_user(&db, &caller, "Admin");
        seed_org_member(&db, &f.org_id, &caller);
        let answer = field_policy_preview_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            0,
            0,
            "user".to_string(),
            caller,
        )
        .await
        .unwrap();
        let BusPayload::FieldPolicyPreviewResponse {
            record,
            applied,
            limited_by_caller,
            ..
        } = answer
        else {
            panic!("unexpected response");
        };
        // The caller's rule shows a and b: the record is shorter by c, which
        // is neither listed nor changed by the subject's (identical) rule.
        assert_eq!(
            record.payload_preview,
            [vec![0x08, 5], vec![0x12, 3], b"bee".to_vec()].concat()
        );
        assert!(applied.iter().all(|a| a.field != "c"));
        assert!(
            limited_by_caller,
            "the shorter record is the caller's own rule at work"
        );
    }

    #[tokio::test]
    async fn field_policy_binary_schema_of_a_record_is_the_readers_sub_schema_and_the_fields_come_from_the_pattern(
    ) {
        let (_guard, db) = bus_fixture();
        let f = binary_fixture(&db).await;
        let inst = fixture_instance_id();
        // The caller reads through its own rule (a, b): the browse carries the
        // id of that sub-schema.
        let browse = messages_browse_v1(
            &f.ctx,
            inst.as_str(),
            f.topic.clone(),
            None,
            vec![],
            10,
            None,
            None,
        )
        .await
        .expect("browse");
        let BusPayload::MessagesBrowseResponse { result } = browse else {
            panic!("unexpected")
        };
        let record = &result.records[0];
        assert_eq!(
            record.payload_preview,
            [vec![0x08, 5], vec![0x12, 3], b"bee".to_vec()].concat()
        );
        assert_ne!(record.schema_ref_id, 0);
        let answer =
            schema_for_record_get_v1(&f.ctx, inst.as_str(), f.topic.clone(), record.schema_ref_id)
                .await
                .expect("the reader's sub-schema");
        let BusPayload::SchemaForRecordGetResponse { schema } = answer else {
            panic!("unexpected")
        };
        assert!(schema.derived);
        assert_eq!(schema.schema_type, "protobuf");
        assert_eq!(schema.schema_ref_id, record.schema_ref_id);
        assert!(
            schema.schema_text.contains("string b = 2") && !schema.schema_text.contains("string c")
        );
        let err = schema_for_record_get_v1(
            &f.ctx,
            inst.as_str(),
            f.topic.clone(),
            record.schema_ref_id ^ 1,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::NotFound, "{}", err.message);

        let subject = {
            let t = topics::get_topic(&f.ctx.state.db, inst.as_str(), &f.org_id, &f.topic)
                .unwrap()
                .unwrap();
            t.schema_id.unwrap()
        };
        let fields = schema_fields_get_v1(&f.ctx, inst.as_str(), subject.clone(), None)
            .await
            .unwrap();
        let BusPayload::SchemaFieldsGetResponse {
            schema_type,
            version,
            fields,
            ..
        } = fields
        else {
            panic!("unexpected")
        };
        assert_eq!(
            (schema_type.as_str(), version, fields),
            (
                "protobuf",
                1,
                vec!["a".to_string(), "b".to_string(), "c".to_string()]
            )
        );
        // A text pattern names no fields of binary messages.
        schema_registry::registry::register(
            &f.ctx.state.db,
            inst.as_str(),
            &f.org_id,
            "t.json",
            schema_registry::SchemaType::JsonSchema,
            r#"{"type":"object"}"#,
            None,
            None,
        )
        .unwrap();
        let err = schema_fields_get_v1(&f.ctx, inst.as_str(), "t.json".to_string(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{}", err.message);
    }

    #[tokio::test]
    async fn field_policy_binary_pattern_is_not_served_whole_to_a_reader_whose_rule_hides_fields() {
        let (_guard, db) = bus_fixture();
        let f = binary_fixture(&db).await;
        let inst = fixture_instance_id();
        let subject = {
            let t = topics::get_topic(&f.ctx.state.db, inst.as_str(), &f.org_id, &f.topic)
                .unwrap()
                .unwrap();
            t.schema_id.unwrap()
        };
        // A reader of the org: the matrix lets it read, no org Admin role.
        let reader = format!("u-reader-{}", uuid::Uuid::new_v4());
        seed_user(&db, &reader, "Czytelnik");
        seed_org_member(&db, &f.org_id, &reader);
        seed_bus_permissions(&db, &reader, &["bus.read"]);
        let reader_ctx = handler_ctx(db.clone(), org_context(&f.org_id, &reader, &[]));

        // No rule of its own: the pattern is readable like any other.
        schema_get_v1(&reader_ctx, inst.as_str(), subject.clone(), None)
            .await
            .expect("no rule, no limit");
        schema_fields_get_v1(&reader_ctx, inst.as_str(), subject.clone(), None)
            .await
            .expect("no rule, no limit");

        // A rule hiding `c`: neither the pattern text nor its field list.
        set_rule(&f, "user", &reader, &["a", "b"], &[], &[])
            .await
            .expect("the reader's rule");
        let denied = schema_get_v1(&reader_ctx, inst.as_str(), subject.clone(), None)
            .await
            .unwrap_err();
        assert_eq!(
            denied.code,
            ProtocolErrorCode::PolicyDenied,
            "{}",
            denied.message
        );
        let denied = schema_fields_get_v1(&reader_ctx, inst.as_str(), subject.clone(), None)
            .await
            .unwrap_err();
        assert_eq!(
            denied.code,
            ProtocolErrorCode::PolicyDenied,
            "{}",
            denied.message
        );

        // The topic's administrator keeps both, rule or not.
        schema_get_v1(&f.ctx, inst.as_str(), subject.clone(), None)
            .await
            .expect("administrator");
        schema_fields_get_v1(&f.ctx, inst.as_str(), subject, None)
            .await
            .expect("administrator");
    }

    #[tokio::test]
    async fn field_policy_list_returns_the_masked_and_hashed_fields() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &["pesel"],
            &["name"],
        )
        .await
        .unwrap();
        match field_policy_list_v1(&f.ctx, fixture_instance_id().as_str(), f.topic.clone())
            .await
            .unwrap()
        {
            BusPayload::FieldPolicyListResponse { policies } => {
                let group = policies
                    .iter()
                    .find(|p| p.subject_type == "group" && p.subject_id == f.group)
                    .expect("the group rule");
                assert_eq!(group.fields, ["id", "name", "pesel"]);
                assert_eq!(group.masked_fields, ["pesel"]);
                assert_eq!(group.hashed_fields, ["name"]);
                let any = policies.iter().find(|p| p.subject_type == "any").unwrap();
                assert!(any.masked_fields.is_empty() && any.hashed_fields.is_empty());
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn field_policy_set_refuses_masks_the_rule_cannot_carry() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let refusal = |err: ProtocolError| {
            assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{}", err.message);
            err.message
        };
        assert!(refusal(
            set_rule(&f, "group", &f.group, &["id"], &["pesel"], &[])
                .await
                .unwrap_err()
        )
        .ends_with(field_policies::MASK_HASH_NOT_SHOWN));
        assert!(refusal(
            set_rule(&f, "group", &f.group, &["id"], &["id"], &["id"])
                .await
                .unwrap_err()
        )
        .ends_with(field_policies::MASK_HASH_OVERLAP));
        let write = field_policy_set_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            "any".to_string(),
            "*".to_string(),
            "write".to_string(),
            vec!["id".to_string()],
            vec![],
            Some(vec!["id".to_string()]),
            Some(vec![]),
            None,
            false,
        )
        .await
        .unwrap_err();
        assert!(refusal(write).ends_with(field_policies::MASK_HASH_READ_ONLY));
    }

    async fn rotate_request(
        ctx: &HandlerContext,
        version: u32,
    ) -> Result<BusPayload, ProtocolError> {
        field_hash_key_rotate_v1(ctx, fixture_instance_id().as_str(), version).await
    }

    async fn key_info(ctx: &HandlerContext) -> BusFieldHashKeyWire {
        match field_hash_key_info_v1(ctx, fixture_instance_id().as_str())
            .await
            .unwrap()
        {
            BusPayload::FieldHashKeyInfoResponse { key } => key,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// F4 B7: the first rule that hashes makes the organization's key; the
    /// rotation needs the version the confirmation named and is audited with
    /// what it affects, never with a key. Its name sorts before
    /// `replica_dispatch_rf1_fallback_then_coordinator_path`, like the other
    /// preview tests: it reads records, which a coordinator installed on the
    /// shared instance would refuse.
    #[tokio::test]
    async fn field_policy_hash_key_is_made_by_the_first_hashing_rule_and_rotated_on_request() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let before = key_info(&f.ctx).await;
        assert!(!before.exists, "{before:?}");
        assert_eq!((before.key_version, before.hashing_rules), (0, 0));
        let err = rotate_request(&f.ctx, 1).await.unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::NotFound, "{}", err.message);
        assert!(err.message.starts_with("bus.field_hash_key_not_found"));

        // A mask alone makes no key.
        set_rule(&f, "group", &f.group, &["id", "pesel"], &["pesel"], &[])
            .await
            .unwrap();
        assert!(!key_info(&f.ctx).await.exists);

        set_rule(&f, "group", &f.group, &["id", "name"], &[], &["name"])
            .await
            .unwrap();
        set_rule(&f, "user", &f.own_rule, &["id", "name"], &[], &["name"])
            .await
            .unwrap();
        let info = key_info(&f.ctx).await;
        assert!(info.exists);
        assert_eq!(info.key_version, 1);
        assert_eq!(
            (
                info.hashing_rules,
                info.hashing_topics,
                info.hashing_instances
            ),
            (2, 1, 1)
        );
        let hash = preview(&f, "group", &f.group).await.unwrap().0["name"].clone();

        // Only with the version the confirmation named.
        for stale in [0, 2] {
            let err = rotate_request(&f.ctx, stale).await.unwrap_err();
            assert_eq!(err.code, ProtocolErrorCode::Conflict, "{}", err.message);
            assert!(err.message.starts_with("bus.field_hash_key_changed"));
        }
        assert_eq!(key_info(&f.ctx).await.key_version, 1);

        let rotated = match rotate_request(&f.ctx, 1).await.unwrap() {
            BusPayload::FieldHashKeyRotateResponse { key } => key,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(rotated.key_version, 2);
        assert!(rotated.rotated_at_ms > info.rotated_at_ms);
        assert_eq!(rotated.hashing_rules, 2);
        assert_ne!(
            preview(&f, "group", &f.group).await.unwrap().0["name"],
            hash,
            "old hashes stop matching"
        );
        // Used up: the same confirmation does not rotate twice.
        assert_eq!(
            rotate_request(&f.ctx, 1).await.unwrap_err().code,
            ProtocolErrorCode::Conflict
        );

        let rows = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.field_policy.hash_key.rotate".to_string()),
                ..Default::default()
            },
            0,
            500,
        )
        .expect("audit");
        let ours: Vec<_> = rows
            .iter()
            .filter(|r| r.resource.as_deref() == Some(f.org_id.as_str()))
            .collect();
        assert_eq!(ours.len(), 5, "the refused attempts leave a row too");
        let ok = ours
            .iter()
            .filter(|r| {
                r.details
                    .as_deref()
                    .is_some_and(|d| d.starts_with("outcome=ok"))
            })
            .count();
        assert_eq!(ok, 1);
        let done = ours
            .iter()
            .find(|r| {
                r.details
                    .as_deref()
                    .is_some_and(|d| d.starts_with("outcome=ok"))
            })
            .unwrap();
        assert_eq!(
            done.details.as_deref(),
            Some("outcome=ok from_version=1 to_version=2 rules=2 topics=1 instances=1")
        );
        let key_hex = bus::instance(&fixture_instance_id())
            .unwrap()
            .field_hash_keys()
            .export()
            .unwrap()
            .into_iter()
            .find(|k| k.org_id == f.org_id)
            .unwrap()
            .key_hex;
        assert!(rows.iter().all(|r| {
            !r.details
                .as_deref()
                .unwrap_or_default()
                .contains(key_hex.as_str())
        }));
    }

    /// The key information and the rotation are for the bus administrator
    /// (`bus.admin` and the organization Admin role), not for a reader or an
    /// instance administrator who is not an organization administrator.
    #[tokio::test]
    async fn field_policy_hash_key_window_needs_the_bus_administrator() {
        let (_guard, db) = bus_fixture();
        let reader_id = format!("u-hk-reader-{}", uuid::Uuid::new_v4());
        let reader_org = seed_bus_permissions(&db, &reader_id, &["bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&reader_org, &reader_id, &[]));
        let matrix_id = format!("u-hk-matrix-{}", uuid::Uuid::new_v4());
        let matrix_org = seed_membership(&db, &matrix_id, "org_admin");
        let matrix_only = handler_ctx(db.clone(), org_context(&matrix_org, &matrix_id, &[]));
        for ctx in [&reader, &matrix_only] {
            let info = field_hash_key_info_v1(ctx, fixture_instance_id().as_str())
                .await
                .unwrap_err();
            assert_eq!(info.code, ProtocolErrorCode::PolicyDenied);
            assert_eq!(
                rotate_request(ctx, 1).await.unwrap_err().code,
                ProtocolErrorCode::PolicyDenied
            );
        }
    }

    /// While alive, the node of the fixture is not an operator.
    struct DemotedNode(DbPool);

    impl DemotedNode {
        fn new(db: &DbPool) -> Self {
            db.write()
                .unwrap()
                .execute(
                    "UPDATE sync_nodes SET operator = 0 WHERE node_id = 'test-node'",
                    [],
                )
                .unwrap();
            Self(db.clone())
        }
    }

    impl Drop for DemotedNode {
        fn drop(&mut self) {
            let _ = self.0.write().unwrap().execute(
                "UPDATE sync_nodes SET operator = 1 WHERE node_id = 'test-node'",
                [],
            );
        }
    }

    async fn rule_on(
        f: &PreviewFixture,
        subject_type: &str,
        subject_id: &str,
    ) -> BusFieldPolicyWire {
        match field_policy_list_v1(&f.ctx, fixture_instance_id().as_str(), f.topic.clone())
            .await
            .unwrap()
        {
            BusPayload::FieldPolicyListResponse { policies } => policies
                .into_iter()
                .find(|p| {
                    p.subject_type == subject_type
                        && p.subject_id == subject_id
                        && p.direction == "read"
                })
                .expect("the rule"),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// What a client sends that knows no masks: `fields` only.
    async fn set_rule_marks(
        f: &PreviewFixture,
        subject_id: &str,
        fields: &[&str],
        masked: Option<&[&str]>,
        hashed: Option<&[&str]>,
    ) -> Result<BusPayload, ProtocolError> {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        field_policy_set_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            "group".to_string(),
            subject_id.to_string(),
            "read".to_string(),
            names(fields),
            vec![],
            masked.map(names),
            hashed.map(names),
            None,
            false,
        )
        .await
    }

    /// F4 B7 review R1 P2-5: a client from before masking (a stale dashboard
    /// tab) edits a rule by sending `fields` alone. That is not "show them as
    /// they are": the masks and hashes the rule has stay, narrowed to `fields`.
    /// Only an explicit empty list removes them.
    #[tokio::test]
    async fn field_policy_set_from_a_client_that_knows_no_masks_keeps_the_stored_ones() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &["pesel"],
            &["name"],
        )
        .await
        .unwrap();

        // The stale editor re-saves the same fields.
        set_rule_marks(&f, &f.group, &["id", "name", "pesel"], None, None)
            .await
            .unwrap();
        let rule = rule_on(&f, "group", &f.group).await;
        assert_eq!(rule.fields, ["id", "name", "pesel"]);
        assert_eq!(
            (rule.masked_fields, rule.hashed_fields),
            (vec!["pesel".to_string()], vec!["name".to_string()])
        );
        assert_eq!(
            preview(&f, "group", &f.group).await.unwrap().0["pesel"],
            "********345",
            "the field is still masked when read"
        );

        // It narrows the rule: a field it drops takes its mark along; a field
        // it adds is shown as it is.
        set_rule_marks(&f, &f.group, &["id", "pesel", "extra"], None, None)
            .await
            .unwrap();
        let rule = rule_on(&f, "group", &f.group).await;
        assert_eq!(rule.fields, ["extra", "id", "pesel"]);
        assert_eq!(
            (rule.masked_fields, rule.hashed_fields),
            (vec!["pesel".to_string()], vec![])
        );

        // A client that names one list keeps the other.
        set_rule_marks(
            &f,
            &f.group,
            &["id", "pesel", "extra"],
            Some(&["extra"]),
            None,
        )
        .await
        .unwrap();
        let rule = rule_on(&f, "group", &f.group).await;
        assert_eq!(rule.masked_fields, ["extra"]);

        // Only `Some(empty)` removes them.
        set_rule_marks(
            &f,
            &f.group,
            &["id", "pesel", "extra"],
            Some(&[]),
            Some(&[]),
        )
        .await
        .unwrap();
        let rule = rule_on(&f, "group", &f.group).await;
        assert!(rule.masked_fields.is_empty() && rule.hashed_fields.is_empty());
        assert_eq!(rule.fields, ["extra", "id", "pesel"]);

        // A rule that is new to the stale client has nothing to keep.
        set_rule_marks(&f, "g-new", &["id"], None, None)
            .await
            .unwrap();
        let new_rule = rule_on(&f, "group", "g-new").await;
        assert!(new_rule.masked_fields.is_empty() && new_rule.hashed_fields.is_empty());
    }

    /// F4 B7 review R1 P3-2: only an operator node can hand a new key to the
    /// others, so a node that is none neither makes the key (with the first
    /// hashing rule) nor rotates it - a clear refusal, not a silent "ok" that
    /// leaves the node hashing with a key of its own.
    #[tokio::test]
    async fn a_node_that_is_not_an_operator_neither_makes_nor_rotates_the_hash_key() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let demoted = DemotedNode::new(&db);

        let err = set_rule(&f, "group", &f.group, &["id", "name"], &[], &["name"])
            .await
            .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
        assert!(
            err.message.starts_with("bus.operator_node_required"),
            "{}",
            err.message
        );
        assert!(
            !err.message.contains("test-node"),
            "the text names no node: {}",
            err.message
        );
        assert!(!key_info(&f.ctx).await.exists, "no key was made");
        assert!(
            !key_info(&f.ctx).await.can_rotate_here,
            "the window is told this node cannot rotate"
        );
        assert!(
            rule_on(&f, "group", &f.group)
                .await
                .hashed_fields
                .is_empty(),
            "no rule was left behind"
        );
        // A mask needs no key, so it is not refused.
        set_rule(&f, "group", &f.group, &["id", "pesel"], &["pesel"], &[])
            .await
            .unwrap();

        // The organization's key arrives from an operator (the mesh adopts it).
        let svc = bus::instance(&fixture_instance_id()).expect("fixture instance");
        assert!(svc
            .field_hash_keys()
            .adopt(&bus::field_hash_key::FieldHashKeyVersion {
                org_id: f.org_id.clone(),
                key_version: 1,
                created_at_ms: 1,
                rotated_at_ms: 1,
                key_hex: zeroize::Zeroizing::new("ab".repeat(32)),
            })
            .unwrap());
        // Now a hashing rule only reads the key it has.
        set_rule(&f, "group", &f.group, &["id", "name"], &[], &["name"])
            .await
            .unwrap();
        assert_eq!(key_info(&f.ctx).await.key_version, 1);

        let err = rotate_request(&f.ctx, 1).await.unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
        assert!(
            err.message.starts_with("bus.operator_node_required"),
            "{}",
            err.message
        );
        assert_eq!(key_info(&f.ctx).await.key_version, 1, "nothing rotated");

        drop(demoted);
        assert!(key_info(&f.ctx).await.can_rotate_here);
        assert_eq!(
            match rotate_request(&f.ctx, 1).await.unwrap() {
                BusPayload::FieldHashKeyRotateResponse { key } => key.key_version,
                other => panic!("unexpected response: {other:?}"),
            },
            2
        );
    }

    /// F4 B7 review R2 P2-1: the dashboard sends the hashes a rule already has
    /// with every edit. An edit that adds no hashed field is not held up by a
    /// key that has not reached this node; one that adds a field is, and says
    /// the key is on its way (not that the node is no operator) because the
    /// organization already hashes with one.
    #[tokio::test]
    async fn field_policy_an_edit_keeping_its_hashes_is_not_held_up_by_a_key_that_has_not_arrived()
    {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        set_rule(&f, "group", &f.group, &["id", "name"], &[], &["name"])
            .await
            .expect("an operator node makes the key");
        // The key has not reached this node (a replicated rule, no key).
        db.write()
            .unwrap()
            .execute("DELETE FROM bus_field_hash_keys", [])
            .unwrap();
        let demoted = DemotedNode::new(&db);

        // Another field of the same rule changes; the hash stays.
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &[],
            &["name"],
        )
        .await
        .expect("an edit that adds no hashed field goes through");
        assert_eq!(
            rule_on(&f, "group", &f.group).await.fields,
            ["id", "name", "pesel"]
        );

        // A new hashed field needs the key: refused as "not synced", not as "no operator".
        let err = set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &[],
            &["name", "pesel"],
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
        assert!(
            err.message.starts_with("bus.hash_key_not_synced"),
            "{}",
            err.message
        );
        assert!(!err.message.contains("test-node"), "{}", err.message);
        // The same on an operator node: a key made here would be a second key.
        drop(demoted);
        let err = set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &[],
            &["name", "pesel"],
        )
        .await
        .unwrap_err();
        assert!(
            err.message.starts_with("bus.hash_key_not_synced"),
            "{}",
            err.message
        );
        assert!(!key_info(&f.ctx).await.exists, "no key was made");

        // What the screen learns: rules hash, no key, so the key is on its way.
        let info = key_info(&f.ctx).await;
        assert!(!info.exists && info.hashing_rules == 1, "{info:?}");
        let (payload, applied, _, key_missing) =
            preview_with_key_flag(&f, "group", &f.group).await.unwrap();
        assert!(key_missing);
        assert!(
            payload.get("name").is_none(),
            "the hashed field is hidden: {payload}"
        );
        assert!(
            applied.contains(&("name".to_string(), "hide".to_string())),
            "{applied:?}"
        );

        // Once the key arrives the field can be added.
        let svc = bus::instance(&fixture_instance_id()).expect("fixture instance");
        assert!(svc
            .field_hash_keys()
            .adopt(&bus::field_hash_key::FieldHashKeyVersion {
                org_id: f.org_id.clone(),
                key_version: 1,
                created_at_ms: 1,
                rotated_at_ms: 1,
                key_hex: zeroize::Zeroizing::new("cd".repeat(32)),
            })
            .unwrap());
        set_rule(
            &f,
            "group",
            &f.group,
            &["id", "name", "pesel"],
            &[],
            &["name", "pesel"],
        )
        .await
        .unwrap();
        let (_, applied, _, key_missing) =
            preview_with_key_flag(&f, "group", &f.group).await.unwrap();
        assert!(!key_missing);
        assert!(
            applied.contains(&("name".to_string(), "hash".to_string())),
            "{applied:?}"
        );
    }

    /// F4 B7 review R2 P3-6: a request that is refused makes no key.
    #[tokio::test]
    async fn field_policy_a_refused_request_makes_no_hash_key() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        // A hash on a WRITING rule is refused by the rule's own checks.
        let err = field_policy_set_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            "group".to_string(),
            f.group.clone(),
            "write".to_string(),
            vec!["id".to_string(), "name".to_string()],
            vec![],
            Some(vec![]),
            Some(vec!["name".to_string()]),
            None,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{}", err.message);
        assert!(
            !key_info(&f.ctx).await.exists,
            "a refused request left a key behind"
        );
        // Nor does a hashed field outside the shown ones.
        let err = set_rule(&f, "group", &f.group, &["id"], &[], &["name"])
            .await
            .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{}", err.message);
        assert!(!key_info(&f.ctx).await.exists);
        // A valid one does.
        set_rule(&f, "group", &f.group, &["id", "name"], &[], &["name"])
            .await
            .unwrap();
        assert!(key_info(&f.ctx).await.exists);
    }

    async fn dlq_list_payloads(f: &PreviewFixture) -> Vec<serde_json::Value> {
        match dlq_list_v1(
            &f.ctx,
            fixture_instance_id().as_str(),
            f.topic.clone(),
            None,
            vec![],
            10,
            None,
            false,
        )
        .await
        .expect("dlq list")
        {
            BusPayload::DlqListResponse { result } => result
                .records
                .into_iter()
                .map(|r| serde_json::from_slice(&r.payload_preview).unwrap())
                .collect(),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// F4 B7 review R1: the DLQ list (`peek_runs`) reads a failed record
    /// through the reader's rule, hash included - the same value a read of the
    /// source topic returns.
    #[tokio::test]
    async fn field_policy_dlq_list_hashes_and_masks_like_the_source_topic() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let caller = f.ctx.org_context.as_ref().unwrap().user_id.clone();
        let g = gate_read(&f.ctx, fixture_instance_id().as_str()).expect("gate");
        let (svc, bctx, topic) = (g.svc.clone(), bus_ctx(&g), f.topic.clone());
        tokio::task::spawn_blocking(move || {
            let cfg = topics::get_topic(svc.db(), bctx.instance_id.as_str(), &bctx.org_id, &topic)
                .unwrap()
                .unwrap();
            let failed = bus::FetchedRecordMeta {
                topic: topic.clone(),
                partition: 0,
                offset: 0,
                timestamp_ms: bus::now_ms(),
                key: None,
                headers: vec![],
                payload: Bytes::from_static(b"{}"),
                schema_id: 0,
            };
            for _ in 0..cfg.max_delivery_attempts {
                svc.note_delivery_failure(
                    &bctx,
                    "g",
                    &topic,
                    0,
                    0,
                    &failed,
                    dlq::DlqReason::ConsumerError,
                    "boom",
                )
                .expect("failure");
            }
        })
        .await
        .unwrap();
        set_rule(
            &f,
            "user",
            &caller,
            &["id", "name", "pesel"],
            &["pesel"],
            &["name"],
        )
        .await
        .unwrap();

        let listed = dlq_list_payloads(&f).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0],
            serde_json::json!({
                "id": "b-1",
                "name": org_key_hash(&f.org_id, "Anna Kowalska"),
                "pesel": "********345",
            }),
            "the stored record is the published one, read through the rule once"
        );
    }

    /// F4 B7 review R1 P2-3: a caller whose own rule hashes a field is
    /// limited when this node holds no key for it, and a read of a hashing
    /// rule without its key shows no hash.
    #[tokio::test]
    async fn field_policy_preview_without_the_key_hides_the_hashed_field_and_flags_it() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let caller = f.ctx.org_context.as_ref().unwrap().user_id.clone();
        // Written under the service, as a peer's ledger operation lands: no
        // key is made with it.
        let names = |v: &[&str]| {
            v.iter()
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<_>>()
        };
        field_policies::set_policy(
            &db,
            fixture_instance_id().as_str(),
            &f.org_id,
            &f.topic,
            "user",
            &caller,
            field_policies::Direction::Read,
            &names(&["id", "name"]),
            &names(&[]),
            &names(&[]),
            &names(&["name"]),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();
        assert!(!key_info(&f.ctx).await.exists);
        let (payload, _, _, key_missing) = preview_with_key_flag(&f, "any", "*").await.unwrap();
        assert_eq!(payload, serde_json::json!({"id": "b-1"}));
        assert!(
            key_missing,
            "the caller's hashed field is not readable here yet, and the answer says why"
        );
        assert!(!key_info(&f.ctx).await.exists, "a read made no key");
    }

    /// Refusals: no org Admin role, no admin right on the topic itself, a
    /// user outside the caller's organization, an unknown subject type, a
    /// missing record.
    #[tokio::test]
    async fn field_policy_preview_refusals() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let inst = fixture_instance_id();

        let stranger = format!("stranger-{}", uuid::Uuid::new_v4().simple());
        seed_user(&db, &stranger, "Obcy");
        seed_org_member(&db, &format!("{}-other", f.org_id), &stranger);
        let err = preview(&f, "user", &stranger).await.unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
        let err = preview(&f, "api_key", "k").await.unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
        let err = preview(&f, "bridge", "k").await.unwrap_err();
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
        let err = preview(&f, "user", "x partition=9 offset=9")
            .await
            .unwrap_err();
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
        let err = field_policy_preview_v1(
            &f.ctx,
            inst.as_str(),
            f.topic.clone(),
            0,
            7,
            "any".to_string(),
            "*".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::NotFound);

        let org = f.ctx.org_context.as_ref().unwrap();
        let no_org_admin = handler_ctx(db.clone(), org_context(&org.org_id, &org.user_id, &[]));
        let err = field_policy_preview_v1(
            &no_org_admin,
            inst.as_str(),
            f.topic.clone(),
            0,
            0,
            "any".to_string(),
            "*".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        acl_set_v1(
            &f.ctx,
            inst.as_str(),
            f.topic.clone(),
            "user".to_string(),
            org.user_id.clone(),
            "deny".to_string(),
            "admin".to_string(),
        )
        .await
        .expect("deny topic admin to the caller");
        let err = preview(&f, "any", "*").await.unwrap_err();
        assert!(
            err.message.starts_with("bus.permission_denied"),
            "{}",
            err.message
        );

        // Every refusal above left a row, and none carries the forged text.
        let rows = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.field_policy.preview".to_string()),
                ..Default::default()
            },
            0,
            500,
        )
        .expect("audit");
        let details: Vec<String> = rows
            .iter()
            .filter(|r| r.resource.as_deref() == Some(f.topic.as_str()))
            .filter_map(|r| r.details.clone())
            .collect();
        let refused = |code: &str| {
            details
                .iter()
                .filter(|d| d.starts_with(&format!("outcome=refused:{code} ")))
                .count()
        };
        // An unknown user and an `api_key` that is not a general key are both
        // subjects that do not exist; `api_key` was `invalid_argument` before
        // key rules were admitted.
        assert_eq!(refused("bus.subject_not_found"), 2);
        assert_eq!(refused("bus.invalid_argument"), 2);
        assert_eq!(refused("bus.record_not_found"), 1);
        assert_eq!(refused("bus.permission_denied"), 1);
        assert_eq!(
            details
                .iter()
                .filter(|d| d.starts_with("outcome=refused:"))
                .count(),
            7
        );
        assert!(details.iter().any(|d| d.starts_with("outcome=refused:bus.subject_not_found subject_type=\"api_key\"")));
        assert!(details
            .iter()
            .any(|d| d.contains("subject_id=\"<invalid>\" partition=0 offset=0")));
        assert!(details.iter().all(|d| !d.contains("partition=9")));

        // A topic name that fails validation never reaches the resource
        // column: the refusal is recorded under "<invalid>".
        let forged = format!("x resource={}", f.topic);
        let err = field_policy_preview_v1(
            &f.ctx,
            inst.as_str(),
            forged.clone(),
            0,
            0,
            "any".to_string(),
            "*".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest);
        let rows = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("bus.field_policy.preview".to_string()),
                ..Default::default()
            },
            0,
            1000,
        )
        .expect("audit");
        assert!(rows
            .iter()
            .all(|r| r.resource.as_deref() != Some(forged.as_str())));
        assert!(rows
            .iter()
            .any(|r| r.resource.as_deref() == Some("<invalid>")));
    }

    /// A data-hiding rule stored under an id outside the write charset
    /// (replicated from a peer, or written before ids were checked) can
    /// still be deleted; an empty id cannot.
    #[tokio::test]
    async fn field_policy_delete_accepts_any_stored_subject_id() {
        let (_guard, db) = bus_fixture();
        let f = preview_fixture(&db).await;
        let inst = fixture_instance_id();
        let org_id = f.ctx.org_context.as_ref().unwrap().org_id.clone();
        field_policies::set_policy(
            &db,
            inst.as_str(),
            &org_id,
            &f.topic,
            "user",
            "legacy id",
            field_policies::Direction::Read,
            &["id".to_string()].into_iter().collect(),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .expect("stored rule");
        field_policy_delete_v1(
            &f.ctx,
            inst.as_str(),
            f.topic.clone(),
            "user".to_string(),
            "legacy id".to_string(),
            "read".to_string(),
            None,
        )
        .await
        .expect("any stored id can be deleted");
        assert!(
            field_policies::list_policies(&db, inst.as_str(), &org_id, &f.topic)
                .unwrap()
                .iter()
                .all(|p| p.subject_id != "legacy id")
        );
        let err = field_policy_delete_v1(
            &f.ctx,
            inst.as_str(),
            f.topic.clone(),
            "user".to_string(),
            String::new(),
            "read".to_string(),
            None,
        )
        .await
        .expect_err("an empty id");
        assert!(
            err.message.starts_with("bus.invalid_argument"),
            "{}",
            err.message
        );
    }

    // =========================================================================
    // M5-0e: bridge handlers
    // =========================================================================

    /// A caller who holds `bus.bridge` and the organisation Admin role, with
    /// the rest of the bus tiers a bridge screen works beside.
    fn bridge_session(db: &DbPool) -> (HandlerContext, String, String) {
        let user_id = format!("u-bridge-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(
            db,
            &user_id,
            &["bus.read", "bus.write", "bus.admin", "bus.bridge"],
        );
        // The ledger of a bridge names its organisation by a foreign key.
        db.write()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                 VALUES (?1, ?1, ?1, datetime('now'))",
                [&org_id],
            )
            .unwrap();
        let ctx = handler_ctx(db.clone(), org_context(&org_id, &user_id, &["org.admin"]));
        (ctx, org_id, user_id)
    }

    fn bridge_wire(name: &str, topic: &str) -> BusBridgeConfigWire {
        BusBridgeConfigWire {
            name: name.to_string(),
            kind: "mqtt".to_string(),
            environment: "dev".to_string(),
            endpoint_json: r#"{"hosts":["broker.example"],"port":1883}"#.to_string(),
            tls_json: String::new(),
            auth_json: r#"{"mechanism":"plain","username":"svc"}"#.to_string(),
            limits_json: String::new(),
            routes: vec![BusBridgeRouteWire {
                route_id: String::new(),
                direction: "out".to_string(),
                topic: topic.to_string(),
                enabled: true,
                external_json: r#"{"topic":"plant/out"}"#.to_string(),
                mapping_json: String::new(),
                loop_guard_json: String::new(),
                on_reject_json: String::new(),
            }],
        }
    }

    async fn make_topic(ctx: &HandlerContext, name: &str) {
        topic_create_v1(
            ctx,
            fixture_instance_id().as_str(),
            name.to_string(),
            BusTopicOptionsWire::default(),
        )
        .await
        .expect("topic create");
    }

    fn detail_of_response(payload: BusPayload) -> BusBridgeDetailWire {
        match payload {
            BusPayload::BridgeCreateResponse { bridge }
            | BusPayload::BridgeUpdateResponse { bridge, .. }
            | BusPayload::BridgeGetResponse { bridge }
            | BusPayload::BridgeSetEnabledResponse { bridge }
            | BusPayload::BridgeKeySetActiveResponse { bridge }
            | BusPayload::BridgeRouteSetResponse { bridge, .. }
            | BusPayload::BridgeRouteRemoveResponse { bridge, .. } => bridge,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn audit_rows(db: &DbPool, action: &str, resource: &str) -> Vec<Option<String>> {
        let conn = db.read().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT details FROM audit_log WHERE action = ?1 AND resource = ?2 ORDER BY id",
            )
            .unwrap();
        stmt.query_map(rusqlite::params![action, resource], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[tokio::test]
    async fn every_bridge_handler_refuses_a_caller_without_the_bridge_lock() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        // bus.admin and org Admin, but no bus.bridge.
        let admin_only = format!("u-nb-{}", uuid::Uuid::new_v4());
        let org = seed_membership(&db, &admin_only, "org_admin");
        let no_perm = handler_ctx(db.clone(), org_context(&org, &admin_only, &["org.admin"]));
        // bus.bridge, but not org Admin.
        let holder = format!("u-nr-{}", uuid::Uuid::new_v4());
        let org = seed_bus_permissions(&db, &holder, &["bus.bridge", "bus.read", "bus.admin"]);
        let no_role = handler_ctx(db.clone(), org_context(&org, &holder, &[]));

        for ctx in [&no_perm, &no_role] {
            let id = || "b".to_string();
            let results = vec![
                bridge::bridge_list_v1(ctx, inst).await,
                bridge::bridge_get_v1(ctx, inst, id()).await,
                bridge::bridge_create_v1(ctx, inst, bridge_wire("x", "t"), false).await,
                bridge::bridge_update_v1(ctx, inst, id(), bridge_wire("x", "t"), 1, false).await,
                bridge::bridge_delete_v1(ctx, inst, id(), "x".to_string()).await,
                bridge::bridge_set_enabled_v1(ctx, inst, id(), true).await,
                bridge::bridge_key_set_active_v1(ctx, inst, id(), false).await,
                bridge::bridge_cursor_reset_v1(
                    ctx,
                    inst,
                    id(),
                    "r".to_string(),
                    "latest".to_string(),
                    None,
                )
                .await,
                bridge::bridge_secret_set_v1(
                    ctx,
                    inst,
                    id(),
                    "password".to_string(),
                    BusBridgeSecretValue::new("s3cret".to_string()),
                )
                .await,
                bridge::bridge_secret_clear_v1(ctx, inst, id(), "password".to_string()).await,
                bridge::bridge_route_set_v1(
                    ctx,
                    inst,
                    id(),
                    bridge_wire("x", "t").routes.remove(0),
                    1,
                )
                .await,
                bridge::bridge_route_remove_v1(ctx, inst, id(), "r".to_string(), 1).await,
                bridge::bridge_status_v1(ctx, inst, id(), true, true).await,
                bridge::bridge_test_v1(ctx, inst, Some(id()), None, vec![]).await,
            ];
            for (n, result) in results.into_iter().enumerate() {
                let err = result.expect_err("refused");
                assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "handler {n}");
            }
        }
    }

    /// Old rows are `key=value` words, new ones JSON; only whitelisted keys come
    /// out, a list is its length, and ids, generations and unknown keys stay in.
    #[test]
    fn journal_facts_keep_only_safe_keys_from_both_audit_formats() {
        let old = bridge::journal_facts(
            "name=plant generation=4 enabled=true secret=password reason=hosts_changed \
             from=idle to=access_refused key_uid=abc",
        );
        let pairs: Vec<(&str, &str)> = old
            .iter()
            .map(|f| (f.key.as_str(), f.value.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("name", "plant"),
                ("enabled", "true"),
                ("secret", "password"),
                ("reason", "hosts_changed"),
                ("from", "idle"),
                ("to", "access_refused"),
            ]
        );
        let new = bridge::journal_facts(
            r#"{"name":"plant","key_uid":"abc","rights_removed":["a","b"],"key_kept":false,"hosts_changed":"yes","route_id":"r-1"}"#,
        );
        let pairs: Vec<(&str, &str)> = new
            .iter()
            .map(|f| (f.key.as_str(), f.value.as_str()))
            .collect();
        assert!(pairs.contains(&("rights_removed", "2")));
        assert!(pairs.contains(&("key_kept", "no")));
        assert!(pairs.contains(&("hosts_changed", "yes")));
        assert!(!pairs
            .iter()
            .any(|(k, _)| *k == "key_uid" || *k == "route_id"));
        assert!(bridge::journal_facts("not facts at all").is_empty());
    }

    /// A consumer group row on this node, as an out pump leaves behind.
    fn seed_group_row(svc: &bus::BusService, org: &str, group: &str, topic: &str) {
        svc.local_db()
            .write()
            .unwrap()
            .execute(
                "INSERT INTO bus_groups (org_id, group_id, topic, commit_mode, paused, \
                 created_at_ms, updated_at_ms) VALUES (?1, ?2, ?3, 'explicit', 0, 1, 1)",
                rusqlite::params![org, group, topic],
            )
            .unwrap();
    }

    /// The key of a bridge is switched off and on by its own request: the
    /// detail says so, each change is one audit row, the journal names it, and
    /// another organisation cannot reach it.
    #[tokio::test]
    async fn a_bridge_key_is_switched_off_and_on_by_its_own_request() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let created = bridge::bridge_create_v1(
            &ctx,
            inst,
            bridge_wire(&format!("key-{}", &tag[..8]), &topic),
            false,
        )
        .await
        .expect("create");
        let detail = detail_of_response(created);
        assert!(detail.key_active);
        let resource = format!("bridge:{}", detail.bridge_id);

        let off = bridge::bridge_key_set_active_v1(&ctx, inst, detail.bridge_id.clone(), false)
            .await
            .expect("switch off");
        assert!(!detail_of_response(off).key_active);
        assert_eq!(
            crate::bus::bridge::store::check_key(&db, &detail.key_uid),
            Err(crate::bus::bridge::store::BridgeKeyError::Disabled)
        );
        // Asking again changes nothing and adds no row.
        bridge::bridge_key_set_active_v1(&ctx, inst, detail.bridge_id.clone(), false)
            .await
            .expect("again");
        assert_eq!(
            audit_rows(&db, "bus.bridge.key_disable", &resource).len(),
            1
        );

        let on = bridge::bridge_key_set_active_v1(&ctx, inst, detail.bridge_id.clone(), true)
            .await
            .expect("switch on");
        assert!(detail_of_response(on).key_active);
        assert_eq!(audit_rows(&db, "bus.bridge.key_enable", &resource).len(), 1);

        // The journal tells them apart, with a time and the bridge's name.
        let status = bridge::bridge_status_v1(&ctx, inst, detail.bridge_id.clone(), false, true)
            .await
            .expect("status");
        match status {
            BusPayload::BridgeStatusResponse { journal, .. } => {
                for code in ["key_disable", "key_enable"] {
                    let entry = journal.iter().find(|j| j.code == code).expect(code);
                    assert!(entry.ts_ms > 1_700_000_000_000, "{}", entry.ts);
                    assert_eq!(entry.action, format!("bus.bridge.{code}"));
                    assert!(entry.facts.iter().any(|f| f.key == "name"));
                }
            }
            other => panic!("unexpected {other:?}"),
        }

        // Another organisation does not find the bridge, and its key stays on.
        let (other_ctx, _, _) = bridge_session(&db);
        let err =
            bridge::bridge_key_set_active_v1(&other_ctx, inst, detail.bridge_id.clone(), false)
                .await
                .expect_err("another org");
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
        assert_eq!(
            crate::bus::bridge::store::check_key(&db, &detail.key_uid),
            Ok(())
        );
    }

    /// The journal reads as codes and safe facts: a route added, changed and
    /// removed and a connection change are four different entries, none of
    /// them carries a route id or a secret.
    #[tokio::test]
    async fn the_journal_tells_route_and_connection_changes_apart() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        let second = format!("t2.{tag}");
        make_topic(&ctx, &topic).await;
        make_topic(&ctx, &second).await;
        let detail = detail_of_response(
            bridge::bridge_create_v1(
                &ctx,
                inst,
                bridge_wire(&format!("jr-{}", &tag[..8]), &topic),
                false,
            )
            .await
            .expect("create"),
        );

        let added = detail_of_response(
            bridge::bridge_route_set_v1(
                &ctx,
                inst,
                detail.bridge_id.clone(),
                bridge_wire("x", &second).routes.remove(0),
                detail.updated_at_ms,
            )
            .await
            .expect("route add"),
        );
        let mut route = added
            .config
            .routes
            .iter()
            .find(|r| r.topic == second)
            .cloned()
            .expect("added route");
        route.enabled = false;
        let changed = detail_of_response(
            bridge::bridge_route_set_v1(
                &ctx,
                inst,
                detail.bridge_id.clone(),
                route.clone(),
                added.updated_at_ms,
            )
            .await
            .expect("route change"),
        );
        let removed = bridge::bridge_route_remove_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            route.route_id.clone(),
            changed.updated_at_ms,
        )
        .await
        .expect("route remove");
        let after_remove = detail_of_response(removed);
        let mut wire = after_remove.config.clone();
        wire.endpoint_json = r#"{"hosts":["other.example"],"port":1883}"#.to_string();
        bridge::bridge_update_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            wire,
            after_remove.updated_at_ms,
            false,
        )
        .await
        .expect("connection change");

        let status = bridge::bridge_status_v1(&ctx, inst, detail.bridge_id.clone(), false, true)
            .await
            .expect("status");
        let journal = match status {
            BusPayload::BridgeStatusResponse { journal, .. } => journal,
            other => panic!("unexpected {other:?}"),
        };
        let codes: Vec<&str> = journal.iter().map(|j| j.code.as_str()).collect();
        for code in [
            "route_add",
            "route_change",
            "route_remove",
            "connection_change",
        ] {
            assert!(codes.contains(&code), "{code} in {codes:?}");
        }
        let added_entry = journal.iter().find(|j| j.code == "route_add").unwrap();
        assert!(added_entry
            .facts
            .iter()
            .any(|f| f.key == "topic" && f.value == second));
        assert!(added_entry
            .facts
            .iter()
            .any(|f| f.key == "direction" && f.value == "out"));
        let connection = journal
            .iter()
            .find(|j| j.code == "connection_change")
            .unwrap();
        assert!(connection
            .facts
            .iter()
            .any(|f| f.key == "hosts_changed" && f.value == "yes"));
        let everything =
            serde_json::to_string(&journal.iter().map(|j| &j.facts).collect::<Vec<_>>()).unwrap();
        assert!(
            !everything.contains(&route.route_id),
            "no route id in the facts"
        );
        assert!(!everything.contains("other.example"));
        assert!(!everything.contains("generation"));
        assert!(journal.iter().all(|j| j.ts_ms > 0));
    }

    /// A route that goes takes its consumer group with it, and the answers say
    /// how many; so does the whole bridge.
    #[tokio::test]
    async fn removing_a_route_or_a_bridge_reports_the_consumer_groups_that_go() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let svc = bus::instance(&inst).expect("engine");
        let inst = inst.as_str();
        let (ctx, org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (first, second) = (format!("t.{tag}"), format!("t2.{tag}"));
        make_topic(&ctx, &first).await;
        make_topic(&ctx, &second).await;
        let name = format!("cg-{}", &tag[..8]);
        let detail = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, bridge_wire(&name, &first), false)
                .await
                .expect("create"),
        );
        let added = detail_of_response(
            bridge::bridge_route_set_v1(
                &ctx,
                inst,
                detail.bridge_id.clone(),
                bridge_wire("x", &second).routes.remove(0),
                detail.updated_at_ms,
            )
            .await
            .expect("second route"),
        );
        for route in &added.config.routes {
            seed_group_row(
                &svc,
                &org,
                &crate::bus::bridge::pump::out_group(&detail.key_uid, &route.route_id),
                &route.topic,
            );
        }
        let removable = added
            .config
            .routes
            .iter()
            .find(|r| r.topic == second)
            .expect("route")
            .route_id
            .clone();
        let removed = bridge::bridge_route_remove_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            removable,
            added.updated_at_ms,
        )
        .await
        .expect("route remove");
        match removed {
            BusPayload::BridgeRouteRemoveResponse {
                consumers_removed, ..
            } => {
                assert_eq!(consumers_removed, 1)
            }
            other => panic!("unexpected {other:?}"),
        }
        let gone = bridge::bridge_delete_v1(&ctx, inst, detail.bridge_id.clone(), name)
            .await
            .expect("delete");
        match gone {
            BusPayload::BridgeDeleteResponse { removal } => {
                assert_eq!(removal.consumers_removed, 2)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A Kafka bridge as the wizard would send it, with `routes`.
    fn kafka_bridge_wire(name: &str, routes: Vec<BusBridgeRouteWire>) -> BusBridgeConfigWire {
        let mut wire = bridge_wire(name, "t");
        wire.kind = "kafka".to_string();
        wire.endpoint_json = r#"{"hosts":["kafka.example"],"port":9092}"#.to_string();
        wire.auth_json = r#"{"mechanism":"none"}"#.to_string();
        wire.routes = routes;
        wire
    }

    fn kafka_route(direction: &str, topic: &str) -> BusBridgeRouteWire {
        BusBridgeRouteWire {
            route_id: String::new(),
            direction: direction.to_string(),
            topic: topic.to_string(),
            enabled: true,
            external_json: if direction == "in" {
                r#"{"topics":["orders"]}"#.to_string()
            } else {
                r#"{"topic":"orders"}"#.to_string()
            },
            mapping_json: String::new(),
            loop_guard_json: String::new(),
            on_reject_json: String::new(),
        }
    }

    /// Moving a read position is refused, before Kafka is asked, for what has
    /// none to move or names no place; and it is `bus.bridge` + org Admin work
    /// like every bridge call (see `every_bridge_handler_refuses...`).
    #[tokio::test]
    async fn a_read_position_move_refuses_what_cannot_have_one_without_asking_kafka() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;

        let mqtt = detail_of_response(
            bridge::bridge_create_v1(
                &ctx,
                inst,
                bridge_wire(&format!("rp-{}", &tag[..8]), &topic),
                false,
            )
            .await
            .expect("create"),
        );
        let route = mqtt.config.routes[0].route_id.clone();
        let refused = |result: Result<BusPayload, ProtocolError>| {
            result.err().map(|e| (e.code, e.message)).expect("refused")
        };
        let (code, message) = refused(
            bridge::bridge_cursor_reset_v1(
                &ctx,
                inst,
                mqtt.bridge_id.clone(),
                route.clone(),
                "earliest".to_string(),
                None,
            )
            .await,
        );
        assert_eq!(code, ProtocolErrorCode::BadRequest);
        assert!(message.starts_with("bus.bridge_invalid"), "{message}");
        assert!(message.contains("Kafka"), "{message}");

        let kafka = detail_of_response(
            bridge::bridge_create_v1(
                &ctx,
                inst,
                kafka_bridge_wire(
                    &format!("rk-{}", &tag[..8]),
                    vec![kafka_route("out", &topic)],
                ),
                false,
            )
            .await
            .expect("create a Kafka bridge"),
        );
        let out_route = kafka.config.routes[0].route_id.clone();
        let (code, message) = refused(
            bridge::bridge_cursor_reset_v1(
                &ctx,
                inst,
                kafka.bridge_id.clone(),
                out_route.clone(),
                "latest".to_string(),
                None,
            )
            .await,
        );
        assert_eq!(code, ProtocolErrorCode::BadRequest);
        assert!(message.starts_with("bus.bridge_invalid"), "{message}");

        let (code, message) = refused(
            bridge::bridge_cursor_reset_v1(
                &ctx,
                inst,
                kafka.bridge_id.clone(),
                "no-such-route".to_string(),
                "latest".to_string(),
                None,
            )
            .await,
        );
        assert_eq!(
            (code, message.as_str()),
            (ProtocolErrorCode::NotFound, "bus.bridge_route_not_found")
        );
        let (code, message) = refused(
            bridge::bridge_cursor_reset_v1(
                &ctx,
                inst,
                "00000000-0000-4000-8000-000000000000".to_string(),
                out_route.clone(),
                "latest".to_string(),
                None,
            )
            .await,
        );
        assert_eq!(
            (code, message.as_str()),
            (ProtocolErrorCode::NotFound, "bus.bridge_not_found")
        );

        for (to, at) in [("middle", None), ("timestamp", None), ("", Some(5))] {
            let (code, message) = refused(
                bridge::bridge_cursor_reset_v1(
                    &ctx,
                    inst,
                    kafka.bridge_id.clone(),
                    out_route.clone(),
                    to.to_string(),
                    at,
                )
                .await,
            );
            assert_eq!(code, ProtocolErrorCode::BadRequest, "{to}");
            assert!(message.starts_with("bus.bridge_invalid"), "{message}");
        }
        assert!(
            audit_rows(
                &db,
                "bus.bridge.cursor_reset",
                &format!("bridge:{}", kafka.bridge_id)
            )
            .is_empty(),
            "a refused move is not a move"
        );
    }

    /// The answer to a delete says whether the bridge had a cursor topic (the
    /// supervisors delete it with the bridge): only a Kafka bridge with an in
    /// route has one.
    #[tokio::test]
    async fn deleting_a_bridge_says_whether_a_cursor_topic_goes_with_it() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let svc = bus::instance(&inst).expect("engine");
        let inst = inst.as_str();
        let (ctx, org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let cursor_removed = |payload: BusPayload| match payload {
            BusPayload::BridgeDeleteResponse { removal } => removal.cursor_removed,
            other => panic!("unexpected {other:?}"),
        };
        for (suffix, routes, has_cursor) in [
            ("in", vec![kafka_route("in", &topic)], true),
            ("out", vec![kafka_route("out", &topic)], false),
        ] {
            let name = format!("cr-{suffix}-{}", &tag[..8]);
            let created = detail_of_response(
                bridge::bridge_create_v1(&ctx, inst, kafka_bridge_wire(&name, routes), false)
                    .await
                    .expect("create"),
            );
            assert_eq!(
                svc.has_bridge_cursor(&org, &created.bridge_id).unwrap(),
                has_cursor,
                "{suffix}"
            );
            let gone = bridge::bridge_delete_v1(&ctx, inst, created.bridge_id.clone(), name)
                .await
                .expect("delete");
            assert_eq!(cursor_removed(gone), has_cursor, "{suffix}");
        }
    }

    fn trust_nodes(db: &DbPool, nodes: &[&str]) {
        for node in nodes {
            repository::add_trusted_node(db, node, "pk", &format!("host-{node}"), "admin", None)
                .expect("trusted node");
        }
    }

    fn untrust_nodes(db: &DbPool, nodes: &[&str]) {
        for node in nodes {
            db.write()
                .unwrap()
                .execute("DELETE FROM trusted_nodes WHERE node_id = ?1", [node])
                .unwrap();
        }
    }

    /// Creating a bridge is refused while a node that receives it does not say
    /// it knows bridges, and the refusal names the node and why. The nodes are
    /// the mesh peers, not the replica holders of this organisation: a member
    /// that holds no partition of it gets the bridge and its key all the same.
    #[tokio::test]
    async fn creating_a_bridge_waits_for_every_node_to_know_bridges() {
        let (_guard, db) = bus_fixture();
        let (svc, coordinator, _bctx) = replica_fixture("0000b501");
        svc.set_replication(coordinator);
        let probe = std::time::Duration::ZERO;
        let peers = ["node-new", "node-old", "node-mute", "node-other"];
        trust_nodes(&db, &peers);

        // The fake snapshot of the organisation lists no node at all.
        *BRIDGE_PEERS.lock().unwrap() = vec![
            ("node-new".to_string(), bus::NodeForwarding::Capable),
            ("node-old".to_string(), bus::NodeForwarding::Lacking),
            ("node-mute".to_string(), bus::NodeForwarding::Unknown),
            ("node-other".to_string(), bus::NodeForwarding::NotAMember),
        ];
        let refused = bridge::require_nodes_ready(
            &svc,
            &db,
            "org-1",
            std::time::Duration::from_millis(1),
        );
        // A list never probes: the unanswered node is `unchecked`, not accused.
        let blockers = bridge::bridge_blockers(&svc, &db, "org-1", probe);
        *BRIDGE_PEERS.lock().unwrap() = Vec::new();

        let err = refused.expect_err("an old node blocks");
        assert_eq!(err.code, ProtocolErrorCode::Conflict);
        assert_eq!(
            err.message,
            "bus.bridge_nodes_not_ready: node-mute=not_answering,node-old=lacks_bridge_support"
        );
        let shown: Vec<(&str, &str)> = blockers
            .iter()
            .map(|b| (b.node_id.as_str(), b.reason.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("node-mute", "unchecked"),
                ("node-old", "lacks_bridge_support")
            ]
        );
        assert_eq!(blockers[1].node_label, "host-node-old");

        // Every node capable or not a member: allowed.
        *BRIDGE_PEERS.lock().unwrap() = vec![
            ("node-new".to_string(), bus::NodeForwarding::Capable),
            ("node-other".to_string(), bus::NodeForwarding::NotAMember),
        ];
        let allowed = bridge::require_nodes_ready(&svc, &db, "org-1", probe);
        *BRIDGE_PEERS.lock().unwrap() = Vec::new();
        untrust_nodes(&db, &peers);
        allowed.expect("every node knows bridges");
    }

    /// With no replication at all the node is alone and knows bridges.
    #[test]
    fn creating_a_bridge_on_a_node_without_replication_is_allowed() {
        let (_guard, db) = bus_fixture();
        let (svc, _coordinator, _bctx) = replica_fixture("0000b502");
        trust_nodes(&db, &["node-old-no-repl"]);
        let allowed = bridge::require_nodes_ready(&svc, &db, "org-1", std::time::Duration::from_secs(1));
        untrust_nodes(&db, &["node-old-no-repl"]);
        allowed.expect("a single node is allowed");
        assert!(bridge::bridge_blockers(&svc, &db, "org-1", std::time::Duration::ZERO).is_empty());
    }

    #[tokio::test]
    async fn a_bridge_lives_through_its_screens_without_ever_returning_a_secret() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, org, user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (orders, commands) = (format!("orders.{tag}"), format!("commands.{tag}"));
        make_topic(&ctx, &orders).await;
        make_topic(&ctx, &commands).await;

        // Create: the key gets `read` on what the out route sends.
        let name = format!("plant-{}", &tag[..8]);
        let created = bridge::bridge_create_v1(ctx_ref(&ctx), inst, bridge_wire(&name, &orders), false)
            .await
            .expect("create");
        let mut serialized = serde_json::to_string(&created).unwrap();
        let detail = detail_of_response(created);
        assert_eq!(detail.config.name, name);
        assert_eq!(detail.config.environment, "dev");
        assert!(detail.key_active);
        let resource = |topic: &str| {
            crate::services::bus_authorizer::topic_acl_resource_id(inst, &org, topic)
        };
        let rights = |db: &DbPool| {
            repository::resource_permissions::list_for_subject(db, "api_key", &detail.key_uid)
                .unwrap()
                .into_iter()
                .map(|r| (r.resource_id, r.action, r.access_level))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rights(&db),
            vec![(resource(&orders), "read".to_string(), "allow".to_string())]
        );

        // A secret goes in and only its name and date come back.
        let secret = "hunter2-very-secret";
        let set = bridge::bridge_secret_set_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            "password".to_string(),
            BusBridgeSecretValue::new(secret.to_string()),
        )
        .await
        .expect("secret set");
        serialized.push_str(&serde_json::to_string(&set).unwrap());
        let secrets = match set {
            BusPayload::BridgeSecretSetResponse { secrets } => secrets,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(secrets.len(), 1);
        assert_eq!(secrets[0].name, "password");
        assert_eq!(secrets[0].set_by.as_deref(), Some(user.as_str()));

        // A second route, `in`, adds `write` on its topic; update and route edits follow.
        let mut inbound = bridge_wire(&name, &commands).routes.remove(0);
        inbound.direction = "in".to_string();
        inbound.external_json = r#"{"filters":["plant/in"]}"#.to_string();
        let routed = bridge::bridge_route_set_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            inbound,
            detail.updated_at_ms,
        )
        .await
        .expect("route set");
        serialized.push_str(&serde_json::to_string(&routed).unwrap());
        let (after_route, in_route) = match routed {
            BusPayload::BridgeRouteSetResponse { bridge, route_id } => (bridge, route_id),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(after_route.config.routes.len(), 2);
        let mut held = rights(&db);
        held.sort();
        let mut want = vec![
            (resource(&orders), "read".to_string(), "allow".to_string()),
            (resource(&commands), "write".to_string(), "allow".to_string()),
        ];
        want.sort();
        assert_eq!(held, want);

        // A stale `expected_updated_at_ms` is a conflict, not an overwrite.
        let stale = bridge::bridge_route_remove_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            in_route.clone(),
            detail.updated_at_ms,
        )
        .await
        .expect_err("stale");
        assert_eq!(stale.code, ProtocolErrorCode::Conflict);
        assert!(stale.message.starts_with("bus.bridge_changed"), "{}", stale.message);

        // Removing the route takes its right away; the `read` stays.
        let removed = bridge::bridge_route_remove_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            in_route,
            after_route.updated_at_ms,
        )
        .await
        .expect("route remove");
        serialized.push_str(&serde_json::to_string(&removed).unwrap());
        assert_eq!(
            rights(&db),
            vec![(resource(&orders), "read".to_string(), "allow".to_string())]
        );

        // Disable, read back, list.
        let disabled =
            bridge::bridge_set_enabled_v1(&ctx, inst, detail.bridge_id.clone(), false)
                .await
                .expect("disable");
        assert!(!detail_of_response(disabled).enabled);
        let listed = bridge::bridge_list_v1(&ctx, inst).await.expect("list");
        serialized.push_str(&serde_json::to_string(&listed).unwrap());
        match listed {
            BusPayload::BridgeListResponse { bridges, .. } => {
                let mine = bridges
                    .iter()
                    .find(|b| b.bridge_id == detail.bridge_id)
                    .expect("listed");
                assert_eq!((mine.routes_out, mine.routes_in), (1, 0));
                assert_eq!(mine.state, "bridge_disabled");
                assert_eq!(mine.address, "broker.example:1883");
            }
            other => panic!("unexpected {other:?}"),
        }
        let status = bridge::bridge_status_v1(&ctx, inst, detail.bridge_id.clone(), true, true)
            .await
            .expect("status");
        serialized.push_str(&serde_json::to_string(&status).unwrap());
        match status {
            BusPayload::BridgeStatusResponse { journal, .. } => {
                let actions: Vec<&str> = journal.iter().map(|j| j.action.as_str()).collect();
                for action in [
                    "bus.bridge.create",
                    "bus.bridge.secret_set",
                    "bus.bridge.route_add",
                    "bus.bridge.route_remove",
                    "bus.bridge.disable",
                ] {
                    assert!(actions.contains(&action), "{action} in {actions:?}");
                }
            }
            other => panic!("unexpected {other:?}"),
        }

        // The connection test: no driver is registered, and it says so.
        let tested = bridge::bridge_test_v1(
            &ctx,
            inst,
            Some(detail.bridge_id.clone()),
            None,
            vec![],
        )
        .await
        .expect("test");
        serialized.push_str(&serde_json::to_string(&tested).unwrap());
        match tested {
            BusPayload::BridgeTestResponse { ok, steps, .. } => {
                assert!(!ok);
                let driver = steps.iter().find(|s| s.step == "driver").expect("driver step");
                assert_eq!(driver.message_code, "driver_unavailable");
                assert!(!driver.ok);
            }
            other => panic!("unexpected {other:?}"),
        }

        // Clearing the secret.
        let cleared = bridge::bridge_secret_clear_v1(
            &ctx,
            inst,
            detail.bridge_id.clone(),
            "password".to_string(),
        )
        .await
        .expect("clear");
        match cleared {
            BusPayload::BridgeSecretClearResponse { secrets } => assert!(secrets.is_empty()),
            other => panic!("unexpected {other:?}"),
        }

        // Nothing that came back (or any audit row) holds the value.
        assert!(!serialized.contains(secret), "a response carried the secret");
        let resource_name = format!("bridge:{}", detail.bridge_id);
        for action in [
            "bus.bridge.create",
            "bus.bridge.route_add",
            "bus.bridge.route_remove",
            "bus.bridge.disable",
            "bus.bridge.secret_set",
            "bus.bridge.secret_clear",
            "bus.bridge.test",
        ] {
            let rows = audit_rows(&db, action, &resource_name);
            assert!(!rows.is_empty(), "no {action} row");
            assert!(
                rows.iter().flatten().all(|d| !d.contains(secret)),
                "{action} row holds the secret"
            );
        }
        let test_row = &audit_rows(&db, "bus.bridge.test", &resource_name)[0];
        assert!(test_row.as_deref().unwrap().contains("first_failure=driver_unavailable"));

        // Delete needs the name typed, then removes the key's rights with it.
        let wrong = bridge::bridge_delete_v1(&ctx, inst, detail.bridge_id.clone(), "nope".to_string())
            .await
            .expect_err("name mismatch");
        assert!(wrong.message.starts_with("bus.bridge_confirm_name_mismatch"));
        let gone = bridge::bridge_delete_v1(&ctx, inst, detail.bridge_id.clone(), name.clone())
            .await
            .expect("delete");
        match gone {
            BusPayload::BridgeDeleteResponse { removal } => {
                assert_eq!(removal.key_uid, detail.key_uid);
                assert!(!removal.key_kept);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(rights(&db).is_empty());
        assert!(!audit_rows(&db, "bus.bridge.delete", &resource_name).is_empty());
        let missing = bridge::bridge_get_v1(&ctx, inst, detail.bridge_id.clone())
            .await
            .expect_err("deleted");
        assert_eq!(missing.code, ProtocolErrorCode::NotFound);
    }

    fn ctx_ref(ctx: &HandlerContext) -> &HandlerContext {
        ctx
    }

    #[tokio::test]
    async fn a_bridge_route_to_a_missing_topic_or_a_taken_name_is_refused_with_a_code() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let err = bridge::bridge_create_v1(
            &ctx,
            inst,
            bridge_wire(&format!("ghost-{}", &tag[..8]), &format!("no.such.{tag}")),
            false,
        )
        .await
        .expect_err("no such topic");
        assert_eq!(err.code, ProtocolErrorCode::NotFound);
        assert!(err.message.starts_with("bus.topic_not_found"), "{}", err.message);

        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let name = format!("twin-{}", &tag[..8]);
        bridge::bridge_create_v1(&ctx, inst, bridge_wire(&name, &topic), false)
            .await
            .expect("first");
        let err = bridge::bridge_create_v1(&ctx, inst, bridge_wire(&name, &topic), false)
            .await
            .expect_err("name taken");
        assert_eq!(err.code, ProtocolErrorCode::Conflict);
        assert_eq!(err.message, "bus.bridge_name_taken");

        let mut bad = bridge_wire(&format!("bad-{}", &tag[..8]), &topic);
        bad.endpoint_json = "[1]".to_string();
        let err = bridge::bridge_create_v1(&ctx, inst, bad, false).await.expect_err("not an object");
        assert!(err.message.starts_with("bus.bridge_invalid"), "{}", err.message);
    }

    /// A `prod` bridge without TLS needs the administrator's explicit
    /// confirmation, and the confirmation is audited.
    #[tokio::test]
    async fn an_unencrypted_prod_bridge_needs_a_confirmation_that_is_audited() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let mut wire = bridge_wire(&format!("prod-{}", &tag[..8]), &topic);
        wire.environment = "prod".to_string();
        let err = bridge::bridge_create_v1(&ctx, inst, wire.clone(), false)
            .await
            .expect_err("unconfirmed");
        assert_eq!(err.message, "bus.bridge_unencrypted_unconfirmed");
        let created = bridge::bridge_create_v1(&ctx, inst, wire, true)
            .await
            .expect("confirmed");
        let id = detail_of_response(created).bridge_id;
        assert_eq!(
            audit_rows(&db, "bus.bridge.unencrypted_confirmed", &format!("bridge:{id}")).len(),
            1
        );
    }

    #[tokio::test]
    async fn the_directory_lists_api_keys_and_the_field_policy_path_takes_one_as_subject() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let name = format!("pol-{}", &tag[..8]);
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, bridge_wire(&name, &topic), false)
                .await
                .expect("create"),
        );
        let ordinary = repository::create_api_key(
            &db,
            &format!("{tag}{tag}"),
            "sk-...p",
            &format!("Mostek: {tag}"),
            "general",
            None,
            60,
        )
        .unwrap()
        .1;

        let (entries, _) = directory_entries(
            subject_directory_v1(&ctx, inst, "api_key".to_string(), tag[..8].to_string())
                .await
                .expect("api key directory"),
        );
        let bridge_key = entries
            .iter()
            .find(|e| e.subject_id == created.key_uid)
            .expect("the bridge key is listed");
        assert_eq!(bridge_key.subject_type, "api_key");
        assert_eq!(bridge_key.bridge_name.as_deref(), Some(name.as_str()));
        let lookalike = entries.iter().find(|e| e.subject_id == ordinary).expect("listed");
        assert_eq!(lookalike.bridge_name, None, "named like a bridge key, but not one");

        // A read rule for the bridge key, written, listed and previewed.
        let set = field_policy_set_v1(
            &ctx,
            inst,
            topic.clone(),
            "api_key".to_string(),
            created.key_uid.clone(),
            "read".to_string(),
            vec!["id".to_string()],
            vec![],
            None,
            None,
            None,
            true,
        )
        .await
        .expect("a rule for an api key");
        assert!(matches!(set, BusPayload::FieldPolicySetResponse), "{set:?}");
        match field_policy_list_v1(&ctx, inst, topic.clone()).await.expect("list") {
            BusPayload::FieldPolicyListResponse { policies, .. } => assert!(
                policies
                    .iter()
                    .any(|p| p.subject_type == "api_key" && p.subject_id == created.key_uid)
            ),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn the_status_reader_of_the_bus_writes_no_browse_audit() {
        let (_guard, db) = bus_fixture();
        let svc = bus::instance(&fixture_instance_id()).expect("bus");
        let before: i64 = db
            .read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 'bus.messages.browse'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let records = svc.read_bridge_status("org-no-status-topic", 0).expect("absent topic");
        assert!(records.is_empty());
        let after: i64 = db
            .read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 'bus.messages.browse'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(before, after);
    }

    // ---- M5-0e review fixes -------------------------------------------------

    fn key_rights(db: &DbPool, key: &str) -> Vec<(String, String, String)> {
        let mut rights: Vec<_> = repository::resource_permissions::list_for_subject(db, "api_key", key)
            .unwrap()
            .into_iter()
            .map(|r| {
                let parts = crate::sync::resource_id::decode_segments(&r.resource_id).unwrap();
                (parts[2].to_string(), r.action, r.access_level)
            })
            .collect();
        rights.sort();
        rights
    }

    /// A second administrator of the same organisation, denied the topic's
    /// admin right.
    fn denied_admin(db: &DbPool, org: &str, topic: &str) -> HandlerContext {
        let user = format!("u-denied-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(
            db,
            &user,
            &["bus.read", "bus.write", "bus.admin", "bus.bridge"],
        );
        let resource = crate::services::bus_authorizer::topic_acl_resource_id(
            fixture_instance_id().as_str(),
            org,
            topic,
        );
        repository::resource_permissions::set_topic_rule(db, &resource, "user", &user, "admin", "deny")
            .unwrap();
        handler_ctx(db.clone(), org_context(org, &user, &["org.admin"]))
    }

    #[tokio::test]
    async fn a_right_the_bridge_key_gains_needs_admin_of_that_topic_in_every_direction() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let name = format!("flip-{}", &tag[..8]);
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, bridge_wire(&name, &topic), false)
                .await
                .expect("create"),
        );
        let other = denied_admin(&db, &org, &topic);
        let route = created.config.routes[0].clone();

        // out -> in on the same topic adds `write`.
        let mut flipped = route.clone();
        flipped.direction = "in".to_string();
        flipped.external_json = r#"{"filters":["plant/in"]}"#.to_string();
        let err = bridge::bridge_route_set_v1(&other, inst, created.bridge_id.clone(), flipped, created.updated_at_ms)
            .await
            .expect_err("a flip adds a right");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);

        // An `in` route beside the `out` one on the same topic adds it too.
        let mut added = route.clone();
        added.route_id = String::new();
        added.direction = "in".to_string();
        added.external_json = r#"{"filters":["plant/in"]}"#.to_string();
        let err = bridge::bridge_route_set_v1(&other, inst, created.bridge_id.clone(), added, created.updated_at_ms)
            .await
            .expect_err("an in route adds a right");
        assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
        assert_eq!(
            key_rights(&db, &created.key_uid),
            vec![(topic.clone(), "read".to_string(), "allow".to_string())]
        );

        // Changing something that adds no right asks nothing of the topic.
        let mut paused = route.clone();
        paused.enabled = false;
        bridge::bridge_route_set_v1(&other, inst, created.bridge_id.clone(), paused, created.updated_at_ms)
            .await
            .expect("no new right");
    }

    #[tokio::test]
    async fn the_key_rights_follow_the_committed_routes_and_repair_themselves() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let mut wire = bridge_wire(&format!("share-{}", &tag[..8]), &topic);
        let mut second = wire.routes[0].clone();
        second.route_id = String::new();
        wire.routes.push(second);
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, wire, false).await.expect("create"),
        );
        let read = vec![(topic.clone(), "read".to_string(), "allow".to_string())];
        assert_eq!(key_rights(&db, &created.key_uid), read);

        // Two routes need the same (topic, read): removing one keeps the right.
        let gone = created.config.routes[0].route_id.clone();
        let after = detail_of_response(
            bridge::bridge_route_remove_v1(&ctx, inst, created.bridge_id.clone(), gone, created.updated_at_ms)
                .await
                .expect("remove"),
        );
        assert_eq!(key_rights(&db, &created.key_uid), read, "the other route still needs it");

        // An earlier failure is repaired by the next edit: the right was lost,
        // and a right nobody's route needs was added by hand.
        let resource = crate::services::bus_authorizer::topic_acl_resource_id(inst, &org, &topic);
        repository::resource_permissions::clear_with_action(&db, "topic", &resource, "api_key", &created.key_uid, "read").unwrap();
        repository::resource_permissions::set_topic_rule(&db, &resource, "api_key", &created.key_uid, "write", "allow").unwrap();
        let mut renamed = after.config.routes[0].clone();
        renamed.enabled = false;
        bridge::bridge_route_set_v1(&ctx, inst, created.bridge_id.clone(), renamed, after.updated_at_ms)
            .await
            .expect("an edit");
        assert_eq!(key_rights(&db, &created.key_uid), read);

        // Removing the last route clears the right.
        let current = detail_of_response(
            bridge::bridge_get_v1(&ctx, inst, created.bridge_id.clone()).await.unwrap(),
        );
        bridge::bridge_route_remove_v1(
            &ctx,
            inst,
            created.bridge_id.clone(),
            current.config.routes[0].route_id.clone(),
            current.updated_at_ms,
        )
        .await
        .expect("remove last");
        assert!(key_rights(&db, &created.key_uid).is_empty());
    }

    #[tokio::test]
    async fn another_organisation_finds_nothing_of_a_bridge_by_its_id() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (owner, _org_a, _) = bridge_session(&db);
        let (ctx, _org_b, _) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&owner, &topic).await;
        let created = detail_of_response(
            bridge::bridge_create_v1(&owner, inst, bridge_wire(&format!("mine-{}", &tag[..8]), &topic), false)
                .await
                .expect("create"),
        );
        let id = || created.bridge_id.clone();
        let results = vec![
            ("get", bridge::bridge_get_v1(&ctx, inst, id()).await),
            ("status", bridge::bridge_status_v1(&ctx, inst, id(), true, true).await),
            ("test", bridge::bridge_test_v1(&ctx, inst, Some(id()), None, vec![]).await),
            (
                "secret_set",
                bridge::bridge_secret_set_v1(&ctx, inst, id(), "password".to_string(), BusBridgeSecretValue::new("x".to_string())).await,
            ),
            (
                "secret_clear",
                bridge::bridge_secret_clear_v1(&ctx, inst, id(), "password".to_string()).await,
            ),
            (
                "route_set",
                bridge::bridge_route_set_v1(&ctx, inst, id(), created.config.routes[0].clone(), created.updated_at_ms).await,
            ),
            (
                "route_remove",
                bridge::bridge_route_remove_v1(&ctx, inst, id(), created.config.routes[0].route_id.clone(), created.updated_at_ms).await,
            ),
            ("set_enabled", bridge::bridge_set_enabled_v1(&ctx, inst, id(), true).await),
            (
                "update",
                bridge::bridge_update_v1(&ctx, inst, id(), created.config.clone(), created.updated_at_ms, false).await,
            ),
            (
                "delete",
                bridge::bridge_delete_v1(&ctx, inst, id(), created.config.name.clone()).await,
            ),
        ];
        for (what, result) in results {
            let err = result.expect_err(what);
            assert_eq!(err.code, ProtocolErrorCode::NotFound, "{what}: {}", err.message);
        }
        // The owner still has it, untouched.
        let still = detail_of_response(bridge::bridge_get_v1(&owner, inst, id()).await.unwrap());
        assert_eq!(still.updated_at_ms, created.updated_at_ms);
        assert!(still.secrets.is_empty());
    }

    #[tokio::test]
    async fn the_key_directory_shows_a_bridge_key_to_its_own_organisation_only() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (owner, _org_a, _) = bridge_session(&db);
        let (stranger, _org_b, _) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&owner, &topic).await;
        let name = format!("secret-name-{}", &tag[..8]);
        let created = detail_of_response(
            bridge::bridge_create_v1(&owner, inst, bridge_wire(&name, &topic), false)
                .await
                .expect("create"),
        );
        let query = tag[..8].to_string();
        let (mine, _) = directory_entries(
            subject_directory_v1(&owner, inst, "api_key".to_string(), query.clone()).await.unwrap(),
        );
        assert_eq!(
            mine.iter().find(|e| e.subject_id == created.key_uid).and_then(|e| e.bridge_name.clone()),
            Some(name.clone())
        );
        let (theirs, _) = directory_entries(
            subject_directory_v1(&stranger, inst, "api_key".to_string(), query).await.unwrap(),
        );
        assert!(theirs.iter().all(|e| e.subject_id != created.key_uid), "the key is hidden");
        assert!(!format!("{theirs:?}").contains(&name), "and so is the name");
    }

    #[tokio::test]
    async fn a_bridge_update_without_route_ids_is_refused_and_leaves_the_bridge_alone() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, bridge_wire(&format!("ids-{}", &tag[..8]), &topic), false)
                .await
                .expect("create"),
        );
        // Only create makes up ids: a save without them would read as "every
        // route is new and the old ones are gone".
        let mut blank = created.config.clone();
        blank.routes[0].route_id = String::new();
        let error = bridge::bridge_update_v1(&ctx, inst, created.bridge_id.clone(), blank, created.updated_at_ms, false)
            .await
            .expect_err("refused");
        assert_eq!(error.code, ProtocolErrorCode::BadRequest);
        assert!(error.message.contains("route_id_required"), "{}", error.message);
        let still = detail_of_response(bridge::bridge_get_v1(&ctx, inst, created.bridge_id.clone()).await.unwrap());
        assert_eq!(still.updated_at_ms, created.updated_at_ms);
        assert_eq!(still.config.routes[0].route_id, created.config.routes[0].route_id);
    }

    #[tokio::test]
    async fn a_connection_to_other_hosts_loses_its_secrets_and_says_so() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let wire = bridge_wire(&format!("hosts-{}", &tag[..8]), &topic);
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, wire.clone(), false).await.expect("create"),
        );
        bridge::bridge_secret_set_v1(&ctx, inst, created.bridge_id.clone(), "password".to_string(), BusBridgeSecretValue::new("hunter2".to_string()))
            .await
            .unwrap();
        let after_secret = detail_of_response(bridge::bridge_get_v1(&ctx, inst, created.bridge_id.clone()).await.unwrap());
        assert_eq!(after_secret.secrets.len(), 1);

        // The same hosts (and a changed login name): the secret stays.
        let mut same = created.config.clone();
        same.auth_json = r#"{"mechanism":"plain","username":"other"}"#.to_string();
        let kept = bridge::bridge_update_v1(&ctx, inst, created.bridge_id.clone(), same, after_secret.updated_at_ms, false)
            .await
            .expect("same hosts");
        let (kept_detail, cleared) = match kept {
            BusPayload::BridgeUpdateResponse { bridge, secrets_cleared } => (bridge, secrets_cleared),
            other => panic!("unexpected {other:?}"),
        };
        assert!(!cleared);
        assert_eq!(kept_detail.secrets.len(), 1);

        // Another host: the secret goes, the row says why, the answer says so.
        let mut moved = kept_detail.config.clone();
        moved.endpoint_json = r#"{"hosts":["elsewhere.example"],"port":1883}"#.to_string();
        let redirected = bridge::bridge_update_v1(&ctx, inst, created.bridge_id.clone(), moved, kept_detail.updated_at_ms, false)
            .await
            .expect("other hosts");
        let (detail, cleared) = match redirected {
            BusPayload::BridgeUpdateResponse { bridge, secrets_cleared } => (bridge, secrets_cleared),
            other => panic!("unexpected {other:?}"),
        };
        assert!(cleared);
        assert!(detail.secrets.is_empty());
        let rows = audit_rows(&db, "bus.bridge.secret_clear", &format!("bridge:{}", created.bridge_id));
        assert!(
            rows.iter().flatten().any(|d| d.contains("secret=password") && d.contains("reason=hosts_changed")),
            "{rows:?}"
        );
        assert!(!rows.iter().flatten().any(|d| d.contains("hunter2")));
    }

    #[tokio::test]
    async fn a_bridge_is_refused_when_its_tls_or_mapping_would_not_run() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;

        let mut bad_tls = bridge_wire(&format!("tls-{}", &tag[..8]), &topic);
        bad_tls.tls_json = r#"{"mode":"sideways"}"#.to_string();
        let err = bridge::bridge_create_v1(&ctx, inst, bad_tls, false).await.expect_err("tls");
        assert_eq!(err.message, "bus.bridge_tls_invalid");

        let mut bad_mapping = bridge_wire(&format!("map-{}", &tag[..8]), &topic);
        bad_mapping.routes[0].mapping_json = r#""not an object""#.to_string();
        let err = bridge::bridge_create_v1(&ctx, inst, bad_mapping, false).await.expect_err("mapping");
        assert_eq!(err.message, "bus.bridge_mapping_invalid");

        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, bridge_wire(&format!("ok-{}", &tag[..8]), &topic), false)
                .await
                .expect("create"),
        );
        let mut route = created.config.routes[0].clone();
        route.mapping_json = r#"{"key":{"nonsense":true}}"#.to_string();
        let err = bridge::bridge_route_set_v1(&ctx, inst, created.bridge_id.clone(), route, created.updated_at_ms)
            .await;
        // Whatever the mapping grammar says about this section, a mapping the
        // runtime cannot parse never reaches the store.
        if let Err(e) = err {
            assert_eq!(e.message, "bus.bridge_mapping_invalid");
        }
        let draft_test = bridge::bridge_test_v1(
            &ctx,
            inst,
            None,
            Some({
                let mut d = bridge_wire("draft", &topic);
                d.tls_json = r#"{"mode":"sideways"}"#.to_string();
                d
            }),
            vec![],
        )
        .await
        .expect("a draft is tested, not refused");
        match draft_test {
            BusPayload::BridgeTestResponse { steps, .. } => {
                assert_eq!(steps[0].step, "config");
                assert_eq!(steps[0].message_code, "config_invalid");
                assert_eq!(steps[0].detail, "section=tls");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_secret_above_the_cap_is_refused_with_a_code() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let big = "x".repeat(64 * 1024 + 1);
        let err = bridge::bridge_secret_set_v1(&ctx, inst, "b".to_string(), "password".to_string(), BusBridgeSecretValue::new(big.clone()))
            .await
            .expect_err("too large");
        assert_eq!(err.message, "bus.bridge_secret_too_large");
        let err = bridge::bridge_test_v1(
            &ctx,
            inst,
            None,
            Some(bridge_wire("draft", "t")),
            vec![tentaflow_protocol::BusBridgeSecretInputWire {
                name: "password".to_string(),
                value: BusBridgeSecretValue::new(big),
            }],
        )
        .await
        .expect_err("too large");
        assert_eq!(err.message, "bus.bridge_secret_too_large");
    }

    #[tokio::test]
    async fn the_topic_rights_of_a_bridge_key_cannot_be_set_through_the_topic_acl() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, bridge_wire(&format!("acl-{}", &tag[..8]), &topic), false)
                .await
                .expect("create"),
        );
        for (level, action) in [("allow", "write"), ("clear", "read"), ("deny", "read")] {
            let err = acl_set_v1(
                &ctx,
                inst,
                topic.clone(),
                "api_key".to_string(),
                created.key_uid.clone(),
                level.to_string(),
                action.to_string(),
            )
            .await
            .expect_err("managed by the routes");
            assert!(err.message.starts_with("bus.bridge_key_managed"), "{level}: {}", err.message);
        }
        assert_eq!(
            key_rights(&db, &created.key_uid),
            vec![(topic.clone(), "read".to_string(), "allow".to_string())]
        );
        // An ordinary general key is still set through the ACL.
        let plain = repository::create_api_key(&db, &format!("{tag}{tag}"), "sk-...q", "plain", "general", None, 60)
            .unwrap()
            .1;
        acl_set_v1(&ctx, inst, topic, "api_key".to_string(), plain, "allow".to_string(), "read".to_string())
            .await
            .expect("an ordinary key");
    }
}
