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
    BusGroupLagSummaryWire, BusGroupPartitionDetailWire, BusGroupSummaryWire,
    BusHeaderWire, BusLagSampleWire, BusLeaderBlockerWire, BusLeaderLoadWire,
    BusLeaderMoveResultWire, BusLeaderMoveWire, BusMessagePreviewWire, BusMessagesBrowseResultWire,
    BusOffsetResetMode, BusPartitionInfoWire, BusPartitionOffsetWire, BusPartitionReplicaWire,
    BusPayload, BusQuotaWire, BusReplicaLagWire, BusReplicaNodeWire, BusReplicationStatusWire,
    BusSchemaSubjectWire, BusSchemaVersionWire, BusSubjectWire, BusTopicAccessWire,
    BusTopicConfigWire, BusTopicDlqSeriesWire, BusTopicOptionsWire,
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

/// TB-05 D3: browsing the message journal (`bus.log`).
#[path = "bus_log.rs"]
mod log;
pub(crate) use log::check_forward_target;

/// TB-05 S4: the overview, the cluster statistics query and the live stream.
#[path = "bus_stats.rs"]
mod stats;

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
        BusServiceError::OrganizationDeleted { org_id } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.organization_deleted: '{org_id}'"),
        ),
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
        BusServiceError::SchemaInUse {
            subject,
            topics,
            unnamed,
        } => ProtocolError::bad_request(format!(
            "bus.invalid_argument: {}",
            bus::schema_in_use_text(&subject, &topics, unnamed)
        )),
        BusServiceError::SchemaDropsRequiredField { field, topic } => {
            ProtocolError::bad_request(format!(
                "bus.invalid_argument: {}",
                bus::schema_drops_field_text(&field, topic.as_deref())
            ))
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
        BusServiceError::TopicCreatedAgain { name } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("bus.topic_created_again: '{name}'"),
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
        BusServiceError::PartialPublish {
            acked,
            uncertain,
            records,
            source,
        } => ProtocolError::internal(format!(
            "bus.partial_publish: {} partition(s) already applied, {} in doubt, {} record(s) sent \
             to the DLQ, before failing: {source}",
            acked.len(),
            uncertain.len(),
            records
                .iter()
                .filter(|fate| **fate == bus::RecordPlace::Quarantined)
                .count()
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
        // Not a passing state: the node has no mesh until it is configured.
        BusServiceError::ReplicationNeedsMesh { topic, copies } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replication_needs_mesh: '{topic}' needs {copies} copies and this node runs \
                 without a mesh, so it holds one"
            ),
        ),
        BusServiceError::DlqGuaranteeFixed { topic } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.dlq_guarantee_fixed: '{topic}' acknowledges a write only on a majority of \
                 its copies"
            ),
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
        BusServiceError::JournalRuleConcealsNothing { topic } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("bus.journal_rule_conceals_nothing: topic '{topic}'"),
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
        ReplError::ReplicaPlanStale {
            topic,
            partition,
            expected_epoch,
            leader_epoch,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replica_plan_stale: the copies of '{topic}'/{partition} changed since the \
                 plan was made (planned at leader epoch {expected_epoch}, now {leader_epoch}); \
                 refresh and plan again"
            ),
        ),
        ReplError::ReplicaRemovalUnsupported {
            topic,
            partition,
            node_id,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replica_removal_unsupported: the change would remove the copy of \
                 '{topic}'/{partition} on '{node_id}'; copies are only ever added"
            ),
        ),
        ReplError::ReplicaAddTooMany {
            topic,
            partition,
            max_copies,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replica_add_too_many: copies of '{topic}'/{partition} are added one at a \
                 time, so it can have at most {max_copies} copies now"
            ),
        ),
        ReplError::ReplicaAddCopiesNotReady {
            topic,
            partition,
            ready,
            needed,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replica_add_copies_not_ready: only {ready} of the {needed} present copies \
                 of '{topic}'/{partition} needed to add one are reachable and caught up; nothing \
                 was changed, bring them back and try again"
            ),
        ),
        ReplError::ReplicaAddNodeOutdated {
            topic,
            partition,
            node_id,
        } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replica_add_node_outdated: '{node_id}' holds a copy of \
                 '{topic}'/{partition} and runs a version that cannot take part in changing the \
                 copies; upgrade it first"
            ),
        ),
        ReplError::ReplicaAddUnconfirmed { topic, partition } => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "bus.replica_add_unconfirmed: adding a copy of '{topic}'/{partition} was not \
                 confirmed; refresh and check its copies before trying again"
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
        ack_guarantee: parse_opt(
            "ack_guarantee",
            w.ack_guarantee,
            topics::AckGuarantee::parse,
        )?,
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
        generation: cfg.generation.to_string(),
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
        ack_guarantee: cfg.ack_guarantee.as_str().to_string(),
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
        generation: cfg.generation.to_string(),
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
        BusPayload::TopicDeleteRequest { name, generation } => {
            topic_delete_v1(ctx, instance_id, name.clone(), generation.as_deref()).await?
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
        BusPayload::StatsSnapshotRequest => stats::stats_snapshot_v1(ctx, instance_id).await?,
        BusPayload::StatsQueryRequest {
            scope,
            from_ms,
            to_ms,
        } => stats::stats_query_v1(ctx, instance_id, scope.clone(), *from_ms, *to_ms).await?,
        BusPayload::StatsExternalScriptRequest { schema, role } => {
            stats::stats_external_script_v1(ctx, instance_id, schema, role).await?
        }
        BusPayload::StatsSettingsGetRequest => {
            stats::stats_settings_get_v1(ctx, instance_id).await?
        }
        BusPayload::StatsSettingsSetRequest {
            enabled,
            storage,
            pg_bridge_id,
            minute_retention_hours,
            hour_retention_days,
        } => {
            let change = stats::SettingsChange {
                enabled: *enabled,
                storage: storage.clone(),
                pg_bridge_id: pg_bridge_id.clone(),
                minute_retention_hours: *minute_retention_hours,
                hour_retention_days: *hour_retention_days,
            };
            stats::stats_settings_set_v1(ctx, instance_id, change).await?
        }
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
            expected_leader_epoch,
        } => {
            replica_reassign_v1(
                ctx,
                instance_id,
                topic.clone(),
                *partition,
                replicas.clone(),
                *expected_leader_epoch,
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
            preview,
        } => {
            bridge::bridge_cursor_reset_v1(
                ctx,
                instance_id,
                bridge_id.clone(),
                route_id.clone(),
                to.clone(),
                *at_ms,
                *preview,
            )
            .await?
        }
        BusPayload::LogQueryRequest { .. } => {
            log::log_query_v1(ctx, instance_id, &envelope.payload).await?
        }
        BusPayload::LogExternalScriptRequest {
            schema,
            table,
            role,
        } => log::log_external_script_v1(ctx, instance_id, schema, table, role).await?,
        BusPayload::LogSourcesRequest { topic } => {
            log::log_sources_v1(ctx, instance_id, topic.as_deref()).await?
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
        // The stream is served by its own handler (`bus_stats.rs`).
        | BusPayload::StatsSubscribeRequest { .. }
        | BusPayload::StatsEvent { .. }
        | BusPayload::StatsQueryResponse { .. }
        | BusPayload::StatsExternalScriptResponse { .. }
        | BusPayload::StatsSettingsGetResponse { .. }
        | BusPayload::StatsSettingsSetResponse { .. }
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
        | BusPayload::BridgeCursorResetResponse { .. }
        | BusPayload::LogQueryResponse { .. }
        | BusPayload::LogExternalScriptResponse { .. }
        | BusPayload::LogSourcesResponse { .. } => {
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
    "BusStatsQueryRequest",
    "tentaflow_ws_handler_bus_stats_query"
);
register_bus_variant!(
    "BusStatsExternalScriptRequest",
    "tentaflow_ws_handler_bus_stats_external_script"
);
register_bus_variant!(
    "BusStatsSettingsGetRequest",
    "tentaflow_ws_handler_bus_stats_settings_get"
);
register_bus_variant!(
    "BusStatsSettingsSetRequest",
    "tentaflow_ws_handler_bus_stats_settings_set"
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
register_bus_variant!("BusLogQueryRequest", "tentaflow_ws_handler_bus_log_query");
register_bus_variant!(
    "BusLogExternalScriptRequest",
    "tentaflow_ws_handler_bus_log_external_script"
);
register_bus_variant!(
    "BusLogSourcesRequest",
    "tentaflow_ws_handler_bus_log_sources"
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
    let (svc, bctx) = (g.svc.clone(), bus_ctx(&g));
    let org_admin = is_org_admin(ctx);
    // The topics of the bridges are the broker's own: not for a user to see,
    // write to or delete (the authorizer refuses it all). Of the rest, the
    // caller sees the ones `topic_visible` lets it know about.
    let topics = run_blocking(move || {
        let topics = topics::list_topics(&db, &instance, &org_id).map_err(map_bus_error)?;
        Ok(topics
            .into_iter()
            .filter(|topic| !topic.name.starts_with(topics::BRIDGE_TOPIC_PREFIX))
            .filter(|topic| topic_visible(svc.topic_access(&bctx, &topic.name), org_admin))
            .collect::<Vec<_>>())
    })
    .await?;
    let wire: Vec<BusTopicSummaryWire> = topics.iter().map(topic_config_to_summary_wire).collect();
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
    generation: Option<&str>,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let expected = generation
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|_| ProtocolError::bad_request("bus.invalid_argument: generation"))?;
    let bctx = bus_ctx(&g);
    let svc = g.svc.clone();
    run_blocking(move || {
        svc.delete_topic(&bctx, &name, expected)
            .map_err(map_bus_error)
    })
    .await?;
    Ok(BusPayload::TopicDeleteResponse)
}

/// Config, per-partition figures and per-group lag of one topic, plus the
/// caller's own rights on it. A topic the caller may not know about
/// (`topic_visible`) is answered like one that does not exist. Everything
/// below the config needs read access to the topic; its administrator without
/// that access still gets the config and `access`, so the UI can say why the
/// rest is not shown. Lag comes from `BusService::group_lag`, which never
/// writes the group's `bus_groups` row.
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
    let org_admin = is_org_admin(ctx);
    let svc = g.svc.clone();
    let bctx_access = bctx.clone();
    let (cfg, (can_read, can_write, topic_admin)) = run_blocking(move || {
        let access = svc.topic_access(&bctx_access, &name_for_cfg);
        topics::get_topic(&db, &instance, &org_id, &name_for_cfg)
            .map_err(map_bus_error)?
            .filter(|_| topic_visible(access, org_admin))
            .map(|cfg| (cfg, access))
            .ok_or_else(|| {
                ProtocolError::not_found(format!("bus.topic_not_found: '{name_for_cfg}'"))
            })
    })
    .await?;
    let access = BusTopicAccessWire {
        can_read,
        can_write,
        can_admin: topic_admin && org_admin,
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

    // This node reads nothing of a topic of another environment, so there are
    // no partitions or groups to describe. Its settings and rules belong to
    // the organization and stay open to whoever may change them.
    if g.svc.check_environment(&cfg).is_err() {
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

/// Whether a caller with these rights (`BusService::topic_access`) may know
/// that the topic exists: one that may read it, and one that administers it,
/// who must still reach the topic to change its rules after denying itself
/// the reading. Administering takes both locks of `gate_admin`, so `bus.admin`
/// delegated by the instance matrix does not show a topic on its own.
fn topic_visible((read, _, admin): (bool, bool, bool), org_admin: bool) -> bool {
    read || (admin && org_admin)
}

/// The one check behind everything that changes who is restricted from what
/// on a topic (its data-hiding rules, the schema derived from them, its access
/// entries, and an API key's topic right) and behind listing the rules: the
/// caller must administer THAT topic - a topic ACL deny on `admin` counts -
/// and hold the organisation Admin role. The instance `bus.admin` tier alone
/// is not enough; it is what an operator delegated by the matrix holds without
/// being an administrator of every topic. Reading the access list itself
/// (`acl_list_v1`) takes `gate_read` and a topic the caller may know about.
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
    let svc = g.svc.clone();
    let (bctx_for_cfg, topic_for_cfg) = (bctx.clone(), topic.clone());
    // The right to read comes before the partition check, whose refusal says
    // how many partitions the topic has.
    let partitions = run_blocking(move || {
        svc.authorized_topic(&bctx_for_cfg, &topic_for_cfg, "peek")
            .map(|c| c.partitions)
            .map_err(map_bus_error)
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
    let dlq_topic = dlq::dlq_topic_name(&source_topic);
    let svc = g.svc.clone();
    let (bctx_for_cfg, dlq_topic_for_cfg) = (bctx.clone(), dlq_topic.clone());
    // As in `messages_browse_v1`: the right to read first.
    let partitions = run_blocking(move || {
        svc.authorized_topic(&bctx_for_cfg, &dlq_topic_for_cfg, "peek")
            .map(|c| c.partitions)
            .map_err(|e| match e {
                BusServiceError::TopicNotFound { name } => ProtocolError::not_found(format!(
                    "bus.topic_not_found: '{name}' (DLQ never used yet)"
                )),
                e => map_bus_error(e),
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
    // §4.3: reading who may touch a topic is not itself privileged, but the
    // entries of a topic the caller may not know about would confirm it: they
    // are answered like a topic without entries.
    let g = gate_read(ctx, instance_id)?;
    let db = ctx.state.db.clone();
    let instance = g.instance.as_str().to_string();
    let org_id = g.org_id.clone();
    let org_admin = is_org_admin(ctx);
    let (svc, bctx) = (g.svc.clone(), bus_ctx(&g));
    let entries = run_blocking(move || {
        if !topic_visible(svc.topic_access(&bctx, &topic), org_admin) {
            return Ok(Vec::new());
        }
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
pub(super) fn push_shared_secrets(ctx: &HandlerContext) {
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
    let org_admin = is_org_admin(ctx);
    let (svc, bctx) = (g.svc.clone(), bus_ctx(&g));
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
                // Only the topics the caller may know about; deleting a schema
                // still checks all of them.
                let mut topics = used_by.remove(&info.subject).unwrap_or_default();
                topics.retain(|topic| topic_visible(svc.topic_access(&bctx, topic), org_admin));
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
/// is on. The refusal names that topic only to a caller that may know about it;
/// to any other it names the pattern.
async fn require_pattern_not_hidden(
    ctx: &HandlerContext,
    g: &Gate,
    subject: &str,
) -> Result<(), ProtocolError> {
    let bctx = bus_ctx(g);
    let svc = g.svc.clone();
    let subject = subject.to_string();
    let org_admin = is_org_admin(ctx);
    run_blocking(move || {
        for topic in svc
            .topics_hiding_pattern_from(&bctx, &subject)
            .map_err(map_bus_error)?
        {
            let access = svc.topic_access(&bctx, &topic);
            if org_admin && access.2 {
                continue;
            }
            return Err(map_bus_error(if topic_visible(access, org_admin) {
                BusServiceError::PermissionDenied {
                    action: bus::BusAction::Admin.as_str(),
                    topic,
                }
            } else {
                BusServiceError::PermissionDenied {
                    action: "read_schema",
                    topic: subject,
                }
            }));
        }
        Ok(())
    })
    .await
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
    let (svc, bctx) = (g.svc.clone(), bus_ctx(&g));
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
        // Past `gate_admin` the caller has the org Admin role.
        .map_err(|e| e.naming_only(|topic| topic_visible(svc.topic_access(&bctx, topic), true)))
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
    let (svc, bctx) = (g.svc.clone(), bus_ctx(&g));
    let removed_versions = run_blocking(move || {
        schema_registry::registry::delete(
            &db,
            &instance,
            &org_id,
            &subject2,
            version,
            deprecate_only,
        )
        // Past `gate_admin` the caller has the org Admin role.
        .map_err(|e| e.naming_only(|topic| topic_visible(svc.topic_access(&bctx, topic), true)))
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

/// Whether bus replication runs on this node for the engine `svc`: the
/// coordinator is installed (`up`), the configured mesh did not start
/// (`mesh_failed`, B1), the mesh runs and this instance's replication did not
/// start (`init_failed`, B2), it is still coming up (`starting`), or no mesh
/// is configured (`standalone`).
fn replication_status_wire(svc: &bus::BusService) -> BusReplicationStatusWire {
    use crate::bus::replication::router::{self, MeshState};
    if svc.replication().is_some() {
        return BusReplicationStatusWire {
            state: "up".to_string(),
            ..Default::default()
        };
    }
    let failed =
        |state: &str, attempts: u32, last_error: &str, since_ms: i64| BusReplicationStatusWire {
            state: state.to_string(),
            failed_attempts: attempts,
            last_error: last_error.to_string(),
            failed_since_ms: since_ms,
        };
    match router::mesh_state() {
        MeshState::Standalone => BusReplicationStatusWire {
            state: "standalone".to_string(),
            ..Default::default()
        },
        MeshState::Failed {
            attempts,
            last_error,
            since_ms,
        } => failed("mesh_failed", attempts, &last_error, since_ms),
        MeshState::Starting | MeshState::Up => {
            let init_failure = crate::bus::instance::BusInstanceId::parse(svc.instance_id())
                .ok()
                .and_then(|id| crate::bus::native::replication_init_failure(&id));
            match init_failure {
                Some(f) => failed("init_failed", f.attempts, &f.last_error, f.since_ms),
                None => BusReplicationStatusWire {
                    state: "starting".to_string(),
                    ..Default::default()
                },
            }
        }
    }
}

fn partition_replica_wire(
    p: &PartitionReplicaInfo,
    configured_replicas: u32,
) -> BusPartitionReplicaWire {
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
        configured_replicas,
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
            // R1: the replication factor each topic is configured with, so a
            // partition placed on fewer nodes shows as short of copies.
            let mut configured: std::collections::HashMap<String, u32> =
                std::collections::HashMap::new();
            let mut partitions: Vec<BusPartitionReplicaWire> = snapshot
                .partitions
                .iter()
                .filter(|p| svc.topic_access(&bctx_for_snapshot, &p.topic).0)
                .map(|p| {
                    let rf = *configured.entry(p.topic.clone()).or_insert_with(|| {
                        topics::get_topic(
                            &db_for_snapshot,
                            svc.instance_id(),
                            &org_id_for_snapshot,
                            &p.topic,
                        )
                        .ok()
                        .flatten()
                        .map(|cfg| cfg.replication_factor)
                        .unwrap_or(0)
                    });
                    partition_replica_wire(p, rf)
                })
                .collect();
            // A partition with no assignment row has no copy and no leader
            // anywhere: listed with none, so it shows as short of copies.
            if let Some(name) = topic_for_snapshot.as_deref() {
                let cfg = topics::get_topic(
                    &db_for_snapshot,
                    svc.instance_id(),
                    &org_id_for_snapshot,
                    name,
                )
                .map_err(map_bus_error)?;
                let unplaced = cfg
                    .as_ref()
                    .and_then(|cfg| svc.unplaced_partitions(&org_id_for_snapshot, cfg))
                    .unwrap_or_default();
                for partition in unplaced {
                    if partitions.iter().any(|p| p.partition == partition) {
                        continue;
                    }
                    partitions.push(BusPartitionReplicaWire {
                        partition,
                        leader_node_id: None,
                        leader_epoch: 0,
                        replicas: Vec::new(),
                        isr: Vec::new(),
                        lagging: Vec::new(),
                        high_watermark: 0,
                        log_end_offset: 0,
                        unavailable_reason: Some(
                            unavailable_reason_str(UnavailableReason::NoAssignment).to_string(),
                        ),
                        preferred_leader_node_id: None,
                        configured_replicas: cfg.as_ref().map_or(0, |c| c.replication_factor),
                    });
                }
                partitions.sort_by_key(|p| p.partition);
            }
            return Ok((nodes, partitions));
        }
        // Honest RF=1 fallback (module doc above): this node is the sole
        // replica for every partition of every topic in scope - unless its
        // coordinator is still awaited (a configured mesh that is not up):
        // then nothing is led here, and every partition says why (B1).
        let awaiting = svc.awaits_replication();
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
                    leader_node_id: (!awaiting).then(|| local_node_id_for_snapshot.clone()),
                    leader_epoch: 0,
                    replicas: vec![local_node_id_for_snapshot.clone()],
                    isr: vec![local_node_id_for_snapshot.clone()],
                    lagging: Vec::new(),
                    high_watermark: stats.high_watermark,
                    log_end_offset: stats.high_watermark,
                    unavailable_reason: awaiting.then(|| "replication_not_started".to_string()),
                    preferred_leader_node_id: Some(local_node_id_for_snapshot.clone()),
                    // What the topic is configured with, mesh or not: a
                    // node alone holds one copy of a topic that wants more,
                    // and the view says so (its writes are refused).
                    configured_replicas: cfg.replication_factor,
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
            // Nothing is led here while the coordinator is awaited.
            leader_count: if awaiting { 0 } else { partition_count },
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

    let replication = Some(replication_status_wire(&g.svc));
    Ok(BusPayload::ReplicaListResponse {
        nodes,
        partitions,
        failovers,
        replication,
    })
}

/// Admin-triggered addition of copies to one partition ("Uzupełnij kopie").
/// `gate_admin` (§4.3: "moves data between nodes") - same double-lock tier
/// every other destructive bus mutation runs at, and PLAN-M2 §1f's own
/// `// Admin` annotation on this wire request.
///
/// Only adds: a list that drops a current copy is refused, since a copy
/// removed before the new ones hold the acknowledged writes could leave a
/// majority without them. The plan names the leader epoch it was made
/// against and is refused when the copies changed since. The change is
/// audited before it is made; with no audit row there is no change.
async fn replica_reassign_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: String,
    partition: Option<u32>,
    replicas: Vec<String>,
    expected_leader_epoch: Option<u32>,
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
    let Some(partition) = partition else {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: copies are added to one partition at a time",
        ));
    };
    let Some(expected_leader_epoch) = expected_leader_epoch else {
        return Err(ProtocolError::bad_request(
            "bus.invalid_argument: expected_leader_epoch is required; refresh and plan again",
        ));
    };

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

    let Some(coordinator) = g.svc.replication() else {
        return Err(ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            "bus.replication_disabled: no replication coordinator installed on this node",
        ));
    };
    let detail = format!(
        "partition={partition} expected_leader_epoch={expected_leader_epoch} replicas={}",
        replicas.join(","),
    );
    let applied = run_blocking(move || {
        audited_replica_change(
            &db,
            &user_id,
            &local_node_id,
            &topic,
            partition,
            &detail,
            || {
                coordinator
                    .add_replicas(&org_id, &topic, partition, expected_leader_epoch, &replicas)
                    .map_err(map_repl_error)
            },
        )
    })
    .await?;

    Ok(BusPayload::ReassignResponse { applied })
}

/// Writes the audit row of a change to a partition's copies, then makes the
/// change through `apply`. With no audit row there is no change: a copy set
/// changed without a record of who asked for it could not be traced back.
fn audited_replica_change(
    db: &crate::db::DbPool,
    user_id: &str,
    node_id: &str,
    topic: &str,
    partition: u32,
    detail: &str,
    apply: impl FnOnce() -> Result<u32, ProtocolError>,
) -> Result<u32, ProtocolError> {
    repository::log_audit(
        db,
        Some(user_id),
        None,
        "bus.replica.reassign",
        Some(topic),
        Some(detail),
        None,
        Some(node_id),
    )
    .map_err(|e| {
        tracing::error!(
            topic = %topic,
            partition,
            error = %e,
            "the change of a partition's copies could not be audited; nothing was changed"
        );
        ProtocolError::internal(
            "bus.replica_audit_failed: the change could not be audited, so it was not made",
        )
    })?;
    apply()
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
pub(super) mod tests {
    use super::*;
    use tentaflow_protocol::{
        BusBridgeConfigWire, BusBridgeDetailWire, BusBridgeRouteWire, BusBridgeSecretValue,
    };

    use crate::db::DbPool;
    use std::sync::{Mutex, OnceLock};
    use tentaflow_protocol::SessionAuth;

    /// The `BusInstanceId` the whole test binary's shared engine runs as.
    /// Every fixture resolves through `bus::instance(&fixture_instance_id())`;
    /// `bus::global()` was deleted in W8 once its last production caller went
    /// away, so there is no longer a way to reach "whichever engine happens to
    /// be the only one running". See `bus_fixture`'s doc for why one shared
    /// engine is used process-wide.
    pub(in crate::dispatch) fn fixture_instance_id() -> bus::instance::BusInstanceId {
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
    pub(in crate::dispatch) fn bus_fixture() -> (std::sync::MutexGuard<'static, ()>, DbPool) {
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

    // ---- OffsetReset::Earliest (M1-R2 review N-1, coordinator decision 1) --

    // ---- Hidden `tf-`-prefixed groups (M1-R2 review N-7, decisions 3/7) ----

    // ---- DLQ discard (M1-R2 review N-5, coordinator decision 2) -----------

    // =========================================================================
    // M2 replication (PLAN-M2 §1e/§1f)
    // =========================================================================

    // ---- SUM/tentabus/POLITYKI-POL-FORMATY.md (F0): field policy CRUD ----

    // ---- SUM/tentabus/DECYZJE-2026-09-22.md, `topic-acl-actions` ----

    // ---- SUM/tentabus/PLAN-F3.md (F3): schema registry CRUD ----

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

    /// TB-08 #23: the topic list carries only the topics the caller may read.
    /// A reader whose group is denied reading a topic does not see it while
    /// another member of the organization does. A topic the reader's other
    /// group may read stays listed although its first group is denied writing
    /// to it: the list asks about reading, not about any rule of the topic.
    /// (Reading is allowed unless denied, `topic_acl_allows`, so a group's
    /// allow row is never what decides on its own.)
    #[tokio::test]
    async fn the_topic_list_shows_only_the_topics_the_caller_may_read() {
        let (_guard, db) = bus_fixture();
        let (admin, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (hidden, shown) = (format!("hidden.{tag}"), format!("shown.{tag}"));
        make_topic(&admin, &hidden).await;
        make_topic(&admin, &shown).await;
        let (reader, other) = (format!("r-{tag}"), format!("o-{tag}"));
        let (denied, readers) = (format!("gd-{tag}"), format!("gr-{tag}"));
        for user in [&reader, &other] {
            seed_user(&db, user, user);
            seed_org_member(&db, &org_id, user);
            seed_bus_permissions(&db, user, &["bus.read"]);
        }
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO user_groups (id, name) VALUES ('{denied}', 'Denied {tag}'); \
                 INSERT INTO user_groups (id, name) VALUES ('{readers}', 'Readers {tag}'); \
                 INSERT INTO group_members VALUES ('{denied}', '{reader}'); \
                 INSERT INTO group_members VALUES ('{readers}', '{reader}');"
            ))
            .unwrap();
        for (topic, group, level, action) in [
            (&hidden, &denied, "deny", "read"),
            (&shown, &denied, "deny", "write"),
            (&shown, &readers, "allow", "read"),
        ] {
            acl_set_v1(
                &admin,
                inst.as_str(),
                topic.clone(),
                "group".to_string(),
                group.clone(),
                level.to_string(),
                action.to_string(),
            )
            .await
            .expect("acl set");
        }
        let listed = |user: &str| {
            let ctx = handler_ctx(db.clone(), org_context(&org_id, user, &[]));
            let tag = tag.clone();
            async move {
                let BusPayload::TopicListResponse { topics } =
                    topic_list_v1(&ctx, fixture_instance_id().as_str())
                        .await
                        .expect("topic list")
                else {
                    panic!("unexpected response");
                };
                let mut names: Vec<String> = topics
                    .into_iter()
                    .map(|t| t.name)
                    .filter(|name| name.ends_with(&tag))
                    .collect();
                names.sort();
                names
            }
        };

        assert_eq!(listed(&reader).await, [shown.clone()]);
        assert_eq!(listed(&other).await, [hidden, shown]);
    }

    /// TB-08 #23: a topic refused to a caller is not confirmed by any answer.
    /// The topic list, the "used by" of the schemas, the topic's details and
    /// its access list answer as if it did not exist, to a reader and to an
    /// operator whose `bus.admin` comes from the instance matrix without the
    /// org Admin role. The administrator who denied itself the reading keeps
    /// the topic everywhere, to be able to change its rules back.
    #[tokio::test]
    async fn a_topic_refused_to_the_caller_is_answered_like_a_missing_one() {
        let (_guard, db) = bus_fixture();
        let (admin, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let subject = format!("result-{tag}");
        schema_register_v1(
            &admin,
            inst.as_str(),
            subject.clone(),
            "json_schema".to_string(),
            r#"{"type":"object"}"#.to_string(),
            None,
        )
        .await
        .expect("schema register");
        // With an unprocessed record, so that a DLQ named after it exists.
        let hidden = topic_with_failed_records(&admin, 1).await;
        let hidden_dlq = dlq::dlq_topic_name(&hidden);
        let shown = format!("shown.{tag}");
        make_topic(&admin, &shown).await;
        for topic in [&hidden, &shown] {
            topic_update_v1(
                &admin,
                inst.as_str(),
                topic.clone(),
                BusTopicOptionsWire {
                    schema_id: Some(subject.clone()),
                    ..Default::default()
                },
            )
            .await
            .expect("bind the schema");
        }
        let (reader, operator, head) =
            (format!("r-{tag}"), format!("op-{tag}"), format!("h-{tag}"));
        for (user, perms) in [
            (&reader, &["bus.read"][..]),
            (&operator, &["bus.read", "bus.admin"][..]),
            (&head, &["bus.read", "bus.admin"][..]),
        ] {
            seed_user(&db, user, user);
            seed_org_member(&db, &org_id, user);
            seed_bus_permissions(&db, user, perms);
            acl_set_v1(
                &admin,
                inst.as_str(),
                hidden.clone(),
                "user".to_string(),
                user.clone(),
                "deny".to_string(),
                "read".to_string(),
            )
            .await
            .expect("deny read");
        }

        for (user, org_perms, sees) in [
            (&reader, &[][..], false),
            (&operator, &[][..], false),
            (&head, &["org.admin"][..], true),
        ] {
            let ctx = handler_ctx(db.clone(), org_context(&org_id, user, org_perms));

            let BusPayload::TopicListResponse { topics } = topic_list_v1(&ctx, inst.as_str())
                .await
                .expect("topic list")
            else {
                panic!("unexpected response");
            };
            let listed = |name: &str| topics.iter().any(|t| t.name == name);
            assert!(listed(&shown), "{user}");
            assert_eq!(listed(&hidden), sees, "{user}");
            assert_eq!(listed(&hidden_dlq), sees, "{user}");

            let BusPayload::SchemaSubjectListResponse { subjects } =
                schema_subject_list_v1(&ctx, inst.as_str())
                    .await
                    .expect("schema list")
            else {
                panic!("unexpected response");
            };
            let used_by = &subjects
                .iter()
                .find(|s| s.subject == subject)
                .expect("the schema itself is listed")
                .used_by_topics;
            assert!(used_by.contains(&shown), "{user}");
            assert_eq!(used_by.contains(&hidden), sees, "{user}");
            assert!(sees || used_by.len() == 1, "{user}: {used_by:?}");

            let BusPayload::AclListResponse { entries } =
                acl_list_v1(&ctx, inst.as_str(), hidden.clone())
                    .await
                    .expect("access list")
            else {
                panic!("unexpected response");
            };
            assert_eq!(entries.len(), if sees { 3 } else { 0 }, "{user}");

            let missing = format!("missing.{tag}");
            let gone = topic_detail_v1(&ctx, inst.as_str(), missing.clone())
                .await
                .expect_err("no such topic");
            for topic in [&hidden, &hidden_dlq] {
                let answer = topic_detail_v1(&ctx, inst.as_str(), topic.clone()).await;
                if sees {
                    let BusPayload::TopicDetailResponse {
                        topic: config,
                        partitions,
                        access: Some(access),
                        ..
                    } = answer.expect("the administrator reaches the topic")
                    else {
                        panic!("unexpected response");
                    };
                    assert_eq!(&config.name, topic);
                    assert!(partitions.is_empty());
                    assert!(access.can_admin && !access.can_read);
                } else {
                    let err = answer.expect_err("the topic must not be confirmed");
                    assert_eq!(err.code, gone.code, "{user}");
                    assert_eq!(
                        err.message.replace(topic.as_str(), ""),
                        gone.message.replace(&missing, ""),
                        "{user}"
                    );
                }
            }
        }
    }

    /// TB-08 #23: what a request is refused with does not name a topic the
    /// caller may not know about, nor tell how many partitions it has. The
    /// reader is under a read rule of the topic and refused the topic itself;
    /// the administrator is refused both reading and administering it.
    #[tokio::test]
    async fn a_refusal_does_not_describe_a_topic_the_caller_may_not_know_about() {
        let (_guard, db) = bus_fixture();
        let (admin, org_id, _) = admin_session(&db);
        let inst = fixture_instance_id();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (subject, hidden, shown) = (
            format!("visit-{tag}"),
            format!("hidden.{tag}"),
            format!("shown.{tag}"),
        );
        let register = |ctx: HandlerContext, text: &'static str| {
            let subject = subject.clone();
            async move {
                schema_register_v1(
                    &ctx,
                    fixture_instance_id().as_str(),
                    subject,
                    "avro".to_string(),
                    text.to_string(),
                    Some("none".to_string()),
                )
                .await
            }
        };
        let session =
            |user: &str, perms: &[&str]| handler_ctx(db.clone(), org_context(&org_id, user, perms));
        register(
            admin.clone(),
            r#"{"type":"record","name":"V","fields":[{"name":"a","type":"int"},{"name":"b","type":"string"}]}"#,
        )
        .await
        .expect("schema register");
        for topic in [&hidden, &shown] {
            topic_create_v1(
                &admin,
                inst.as_str(),
                topic.clone(),
                BusTopicOptionsWire {
                    partitions: Some(3),
                    content_type: Some("application/octet-stream".to_string()),
                    schema_id: Some(subject.clone()),
                    validation: Some("dlq".to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("topic create");
        }
        let (reader, blind) = (format!("r-{tag}"), format!("b-{tag}"));
        for (user, perms) in [
            (&reader, &["bus.read"][..]),
            (&blind, &["bus.read", "bus.admin"][..]),
        ] {
            seed_user(&db, user, user);
            seed_org_member(&db, &org_id, user);
            seed_bus_permissions(&db, user, perms);
        }
        for (subject_type, subject_id, direction, required) in [
            ("user", reader.clone(), "read", vec![]),
            ("any", "*".to_string(), "write", vec!["b".to_string()]),
        ] {
            let fields = match direction {
                "read" => vec!["a".to_string()],
                _ => vec!["a".to_string(), "b".to_string()],
            };
            field_policy_set_v1(
                &admin,
                inst.as_str(),
                hidden.clone(),
                subject_type.to_string(),
                subject_id,
                direction.to_string(),
                fields,
                required,
                Some(vec![]),
                Some(vec![]),
                None,
                false,
            )
            .await
            .expect("field policy set");
        }
        for (user, action) in [(&reader, "read"), (&blind, "read"), (&blind, "admin")] {
            acl_set_v1(
                &admin,
                inst.as_str(),
                hidden.clone(),
                "user".to_string(),
                user.clone(),
                "deny".to_string(),
                action.to_string(),
            )
            .await
            .expect("acl set");
        }

        let ctx = session(&reader, &[]);
        for err in [
            schema_get_v1(&ctx, inst.as_str(), subject.clone(), None)
                .await
                .expect_err("the rule hides a field of the pattern"),
            schema_fields_get_v1(&ctx, inst.as_str(), subject.clone(), None)
                .await
                .expect_err("the rule hides a field of the pattern"),
        ] {
            assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
            assert!(!err.message.contains(&hidden), "{}", err.message);
            assert!(err.message.contains(&subject), "{}", err.message);
        }
        for err in [
            messages_browse_v1(
                &ctx,
                inst.as_str(),
                hidden.clone(),
                None,
                vec![],
                10,
                Some(256),
                None,
            )
            .await
            .expect_err("no right to read"),
            dlq_list_v1(
                &ctx,
                inst.as_str(),
                hidden.clone(),
                None,
                vec![],
                10,
                Some(256),
                true,
            )
            .await
            .expect_err("no right to read"),
        ] {
            assert_eq!(err.code, ProtocolErrorCode::PolicyDenied, "{}", err.message);
            assert!(!err.message.contains("partition"), "{}", err.message);
        }
        // Whoever may read the topic is still told the range it missed.
        let err = messages_browse_v1(
            &ctx,
            inst.as_str(),
            shown.clone(),
            None,
            vec![],
            10,
            Some(256),
            None,
        )
        .await
        .expect_err("no such partition");
        assert!(err.message.contains("(3 partition(s))"), "{}", err.message);

        let ctx = session(&blind, &["org.admin"]);
        let without_b = r#"{"type":"record","name":"V","fields":[{"name":"a","type":"int"}]}"#;
        let delete = |ctx: HandlerContext| {
            let subject = subject.clone();
            async move {
                schema_delete_v1(&ctx, fixture_instance_id().as_str(), subject, None, false)
                    .await
                    .expect_err("topics use the pattern")
                    .message
            }
        };
        let refused = delete(ctx.clone()).await;
        assert!(!refused.contains(&hidden), "{refused}");
        assert!(
            refused.contains("topics the caller may not see"),
            "{refused}"
        );
        assert!(
            refused.ends_with(&format!("is bound by topics: {shown}")),
            "{refused}"
        );
        let refused = register(ctx.clone(), without_b)
            .await
            .expect_err("a write rule requires the field")
            .message;
        assert!(!refused.contains(&hidden), "{refused}");
        assert!(
            refused.contains(
                "field 'b' is required by a write rule of a topic the caller may not see"
            ),
            "{refused}"
        );

        // The administrator of both topics is told which they are.
        let refused = delete(admin.clone()).await;
        assert!(
            refused.ends_with(&format!("is bound by topics: {hidden}, {shown}")),
            "{refused}"
        );
        let refused = register(admin.clone(), without_b)
            .await
            .expect_err("a write rule requires the field")
            .message;
        assert!(
            refused.contains(&format!("by a write rule of topic '{hidden}'")),
            "{refused}"
        );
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
        seed_org_role(db, org_id, user_id, "role-supervisor");
    }

    /// [`seed_org_member`] with the org role `role_id`.
    fn seed_org_role(db: &DbPool, org_id: &str, user_id: &str, role_id: &str) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, status, created_at) \
             VALUES (?1, ?1, ?1, 'active', '2026-09-29T00:00:00Z')",
            rusqlite::params![org_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             VALUES (?1, ?2, ?3, '2026-09-29T00:00:00Z', 'test')",
            rusqlite::params![org_id, user_id, role_id],
        )
        .unwrap();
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
        match stats::stats_snapshot_v1(ctx, fixture_instance_id().as_str())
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

    /// "Uzupełnij kopie" records who asked before it changes a partition's
    /// copies: when the audit row cannot be written, the change is not made.
    #[test]
    fn a_copy_change_that_cannot_be_audited_is_not_made() {
        let open = |refuse_audit: bool| -> DbPool {
            let conn = rusqlite::Connection::open_in_memory().expect("open db");
            crate::db::migrations::run(&conn).expect("run migrations");
            if refuse_audit {
                conn.execute_batch(
                    "CREATE TRIGGER refuse_audit BEFORE INSERT ON audit_log \
                     BEGIN SELECT RAISE(ABORT, 'audit store unavailable'); END;",
                )
                .expect("trigger");
            }
            std::sync::Arc::new(crate::db::Db::from_connection(conn))
        };
        let audit_rows = |db: &DbPool| -> i64 {
            db.write()
                .expect("db")
                .query_row(
                    "SELECT COUNT(*) FROM audit_log WHERE action = 'bus.replica.reassign'",
                    [],
                    |r| r.get(0),
                )
                .expect("count")
        };
        let detail = "partition=0 expected_leader_epoch=4 replicas=A,B,C";
        let mut changes = 0;

        let refused = open(true);
        let err = audited_replica_change(&refused, "user-1", "A", "orders", 0, detail, || {
            changes += 1;
            Ok(1)
        })
        .expect_err("no audit row, no change");
        assert!(
            err.message.contains("bus.replica_audit_failed"),
            "{}",
            err.message
        );
        assert_eq!(changes, 0, "the copies changed without an audit row");

        let audited = open(false);
        let applied = audited_replica_change(&audited, "user-1", "A", "orders", 0, detail, || {
            changes += 1;
            Ok(1)
        })
        .expect("an audited change");
        assert_eq!((applied, changes), (1, 1));
        assert_eq!(audit_rows(&audited), 1);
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
        // The bridge handlers live in `bus_bridge.rs`, behind `gate_bridge`;
        // the journal browser in `bus_log.rs`, behind `gate_log`.
        for handlers in [
            source,
            include_str!("bus_bridge.rs"),
            include_str!("bus_log.rs"),
            include_str!("bus_stats.rs"),
        ] {
            pos = 0;
            while let Some((name, body, end)) = scan_next_v1_handler(handlers, pos) {
                total += 1;
                if [
                    "gate_read(",
                    "gate_write(",
                    "gate_admin(",
                    "gate_bridge(",
                    "gate_log(",
                ]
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

    struct PreviewFixture {
        ctx: HandlerContext,
        topic: String,
        own_rule: String,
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
            topic,
            own_rule,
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

    // =========================================================================
    // M5-0e: bridge handlers
    // =========================================================================

    /// A caller who holds `bus.bridge` and the organisation Admin role, with
    /// the rest of the bus tiers a bridge screen works beside.
    pub(in crate::dispatch) fn bridge_session(db: &DbPool) -> (HandlerContext, String, String) {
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

    pub(in crate::dispatch) fn bridge_wire(name: &str, topic: &str) -> BusBridgeConfigWire {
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
                false,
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
                false,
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
                false,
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
                false,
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
                    false,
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

    /// TB-05 D3: the journal browser is `bus.log` (a bridge owner and org Admin
    /// does not get it) plus the right to read each topic, shows the content
    /// through the caller's own read rule, finds a message by the keyed hash of
    /// its key, and writes one audit row per browse, relayed ones included,
    /// that carries the filters and never the key.
    #[tokio::test]
    async fn the_journal_browser_needs_bus_log_and_the_topic_and_audits_without_the_key() {
        use crate::bus::bridge::journal::browse_tests::{seed_file, Seed};
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let svc = bus::instance(&inst).expect("engine");
        let inst = inst.as_str();
        let (admin, org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&admin, &topic).await;
        let mut wire = bridge_wire(&format!("log-{}", &tag[..8]), &topic);
        wire.kind = "message_log".to_string();
        wire.environment = svc.node_environment().as_str().to_string();
        wire.endpoint_json = r#"{"backend":"sqlite"}"#.to_string();
        wire.auth_json = String::new();
        wire.routes[0].external_json = "{}".to_string();
        let bridge_id = detail_of_response(
            bridge::bridge_create_v1(&admin, inst, wire, false)
                .await
                .expect("create the journal"),
        )
        .bridge_id;
        let request = |key: Option<&str>, named: Option<&str>| BusPayload::LogQueryRequest {
            bridge_id: bridge_id.clone(),
            topic: named.map(str::to_string),
            from_ms: None,
            to_ms: None,
            partition: None,
            offset: None,
            correlation_id: None,
            key: key.map(|k| BusBridgeSecretValue::new(k.to_string())),
            payload_state: None,
            limit: 0,
            direction: String::new(),
            cursor: None,
            include_content: true,
        };
        let dir = tempfile::tempdir().unwrap();

        // The Admin of the bridge has no `bus.log`: refused, and nothing audited.
        let denied = log::gate_log(&admin, inst)
            .map(|_| ())
            .expect_err("bus.log is its own permission");
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);
        let resource = format!("bridge:{bridge_id}");
        assert!(audit_rows(&db, "bus.log.browse", &resource).is_empty());

        let reader_id = format!("u-log-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &reader_id, &["bus.log", "bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&org, &reader_id, &[]));
        // `bus.log` without the right to read the topic.
        let blind_id = format!("u-blind-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &blind_id, &["bus.log"]);
        let blind = handler_ctx(db.clone(), org_context(&org, &blind_id, &[]));
        // The list of journals: a reader of the journal needs no bridge right,
        // the Admin of the bridge needs `bus.log` for it, and only the settings
        // of a topic (the Admin's) learn whether its content may be stored.
        let sources = |response: BusPayload| match response {
            BusPayload::LogSourcesResponse { sources, .. } => sources
                .into_iter()
                .find(|s| s.bridge_id == bridge_id)
                .expect("the journal is listed"),
            other => panic!("unexpected {other:?}"),
        };
        let listed = sources(
            log::log_sources_v1(&reader, inst, None)
                .await
                .expect("bus.log lists the journals"),
        );
        assert_eq!(listed.backend, "sqlite");
        assert_eq!(listed.content_rule, None);
        // The screen offers only topics the caller may read, and says whether
        // a search by key can find anything.
        for (who, readable) in [(&reader, true), (&blind, false)] {
            match log::log_sources_v1(who, inst, None).await.expect("bus.log") {
                BusPayload::LogSourcesResponse {
                    readable_topics,
                    key_search_since_ms,
                    ..
                } => {
                    let topics = readable_topics.expect("said for the journal screen");
                    assert_eq!(topics.contains(&topic), readable, "{topics:?}");
                    assert_eq!(key_search_since_ms, None, "no rule hashes anything");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        for (who, topic) in [(&admin, None), (&reader, Some(topic.as_str()))] {
            let denied = log::log_sources_v1(who, inst, topic)
                .await
                .expect_err("each list has its own permission");
            assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);
        }
        let of_topic = sources(
            log::log_sources_v1(&admin, inst, Some(&topic))
                .await
                .expect("the settings of a topic"),
        );
        assert_eq!(of_topic.content_rule.as_deref(), Some("needs_rule"));
        // The reader's own rule hides `secret` from them.
        crate::bus::field_policies::set_policy(
            &db,
            inst,
            &org,
            &topic,
            "user",
            &reader_id,
            crate::bus::field_policies::Direction::Read,
            &std::collections::BTreeSet::from(["id".to_string()]),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            repository::BusFieldPolicyExpect::Any,
        )
        .expect("the reader's rule");
        let hash_key = svc.field_hash_keys().get_or_create(&org).expect("hash key");
        let now = bus::now_ms();
        let at = |offset: i64, key: Option<&[u8]>, payload: Option<&'static [u8]>, state| Seed {
            key_hash: key.map(|k| hash_key.hash_bytes(k).to_vec()),
            org: org.clone(),
            payload,
            state,
            ..Seed::new(&topic, 0, offset, now - 1_000 + offset)
        };
        let content: &[u8] = br#"{"id":1,"secret":"s1"}"#;
        seed_file(
            dir.path(),
            &bridge_id,
            vec![
                at(1, Some(b"RCP-48100"), Some(content), "masked"),
                at(2, Some(b"RCP-48101"), None, "none"),
                at(3, None, Some(&content[..12]), "truncated"),
            ],
        )
        .await;
        let browse = |who: &HandlerContext, request: BusPayload| {
            let (who, path) = (who.clone(), dir.path().to_path_buf());
            async move {
                let gate = log::gate_log(&who, inst).expect("bus.log holder passes");
                log::log_query_at(&who, &gate, inst, &request, &path)
                    .await
                    .map(|answer| match answer {
                        BusPayload::LogQueryResponse {
                            rows,
                            backend,
                            nodes_answered,
                            nodes_missing,
                            ..
                        } => (rows, backend, nodes_answered, nodes_missing),
                        other => panic!("unexpected {other:?}"),
                    })
            }
        };

        let (all, backend, answered, missing) =
            browse(&reader, request(None, None)).await.expect("browse");
        assert_eq!(all.len(), 3);
        assert_eq!(backend, "sqlite");
        assert_eq!((answered.len(), missing.len()), (1, 0));
        // Newest first: the cut payload cannot be read through the rule, the
        // row without one has nothing to show, the masked one is projected.
        let shown: Vec<(Option<&str>, bool)> = all
            .iter()
            .map(|r| (r.content.as_deref(), r.content_hidden))
            .collect();
        assert_eq!(
            shown,
            vec![(None, true), (None, false), (Some(r#"{"id":1}"#), false)]
        );
        let (by_key, ..) = browse(&reader, request(Some("RCP-48100"), None))
            .await
            .expect("browse");
        assert_eq!(by_key.iter().map(|r| r.offset).collect::<Vec<_>>(), vec![1]);
        assert_eq!(
            by_key[0].key_hash,
            hex::encode(hash_key.hash_bytes(b"RCP-48100")),
            "the row shows the hash, never the key"
        );
        let (none, ..) = browse(&reader, request(Some("RCP-00000"), None))
            .await
            .expect("browse");
        assert!(none.is_empty());

        let audit = audit_rows(&db, "bus.log.browse", &resource);
        assert_eq!(audit.len(), 3, "one row per browse");
        let audit: Vec<String> = audit.into_iter().map(Option::unwrap_or_default).collect();
        assert!(audit[0].contains("key_given=false"), "{}", audit[0]);
        assert!(audit[1].contains("key_given=true"), "{}", audit[1]);
        assert!(
            audit
                .iter()
                .all(|d| !d.contains("RCP-") && !d.contains("via=")),
            "no key, and no relay on a request of this node: {audit:?}"
        );

        // Not a row of a topic the caller may not read, and no asking for one.
        let (unseen, ..) = browse(&blind, request(None, None)).await.expect("browse");
        assert!(unseen.is_empty());
        let denied = browse(&blind, request(None, Some(&topic)))
            .await
            .expect_err("the topic is not theirs to read");
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);
        assert!(denied.message.starts_with("bus.log_topic_denied"));

        // Relayed by another node (a client's `Routing::Forward`): audited too.
        let mut relayed = reader.clone();
        relayed.origin = crate::dispatch::RequestOrigin::Forwarded {
            origin_node_id: "node-x".to_string(),
        };
        let before = audit_rows(&db, "bus.log.browse", &resource).len();
        crate::code_studio::remote_proxy::with_remote_origin(
            "verified-test-assertion".to_string(),
            browse(&relayed, request(None, None)),
        )
        .await
        .expect("relayed browse");
        let audit = audit_rows(&db, "bus.log.browse", &resource);
        assert_eq!(audit.len(), before + 1);
        let last = audit.last().cloned().flatten().unwrap_or_default();
        assert!(last.contains("via=node-x"), "{last}");

        // A browse whose audit row cannot be written gives no page.
        let audit_down = |on: bool| {
            db.write()
                .unwrap()
                .execute_batch(if on {
                    "CREATE TRIGGER test_browse_audit_down BEFORE INSERT ON audit_log \
                     WHEN NEW.action = 'bus.log.browse' \
                     BEGIN SELECT RAISE(ABORT, 'the audit is down'); END;"
                } else {
                    "DROP TRIGGER test_browse_audit_down;"
                })
                .unwrap();
        };
        audit_down(true);
        let failed = browse(&reader, request(None, None)).await;
        audit_down(false);
        let failed = failed.expect_err("no audit row, no page");
        assert!(
            failed.message.starts_with("bus.log_audit_failed"),
            "{}",
            failed.message
        );
        assert_eq!(
            audit_rows(&db, "bus.log.browse", &resource).len(),
            before + 1
        );
    }

    /// Puts the node's environment back however the test ends.
    struct RestoreEnvironment(DbPool, tentaflow_protocol::environment::NodeEnvironment);
    impl Drop for RestoreEnvironment {
        fn drop(&mut self) {
            let _ = crate::services::environment::set_node_environment(&self.0, self.1);
            if let Some(svc) = bus::instance(&fixture_instance_id()) {
                svc.invalidate_environment_cache();
            }
        }
    }

    /// The page of a topic of another environment opens for its administrator,
    /// who manages its settings and rules from any node of the organization:
    /// only the partitions and groups, which this node may not read, are left
    /// out. A refusal of the whole page reads as a missing right.
    #[tokio::test]
    async fn a_topic_of_another_environment_opens_without_its_partitions() {
        use tentaflow_protocol::environment::NodeEnvironment;

        let (_guard, db) = bus_fixture();
        let inst_id = fixture_instance_id();
        let svc = bus::instance(&inst_id).expect("engine");
        let own = svc.node_environment();
        let _restore = RestoreEnvironment(db.clone(), own);
        let (admin, _org, _user) = bridge_session(&db);
        let topic = format!("t.{}", uuid::Uuid::new_v4().simple());
        make_topic(&admin, &topic).await;

        let other = match own {
            NodeEnvironment::Test => NodeEnvironment::Prod,
            _ => NodeEnvironment::Test,
        };
        crate::services::environment::set_node_environment(&db, other).expect("node env");
        svc.invalidate_environment_cache();

        let page = topic_detail_v1(&admin, inst_id.as_str(), topic.clone())
            .await
            .expect("the page opens");
        let BusPayload::TopicDetailResponse {
            topic: shown,
            partitions,
            groups,
            access,
            ..
        } = page
        else {
            panic!("unexpected response");
        };
        assert_eq!(shown.name, topic);
        assert_eq!(shown.environment, own.as_str());
        assert!(partitions.is_empty() && groups.is_empty());
        assert!(access.expect("access").can_admin);
    }

    /// A journal of another environment than the node's is refused before its
    /// secret, file or connection is touched, in both directions, on the node
    /// asked and on a node browsing on behalf of another (as the supervisor
    /// refuses to run such a bridge). The explicit forward of a browse goes
    /// only to a node whose build vets the rows.
    #[tokio::test]
    async fn the_journal_browser_refuses_a_bridge_of_another_environment_before_connecting() {
        use tentaflow_protocol::environment::NodeEnvironment;

        let (_guard, db) = bus_fixture();
        let inst_id = fixture_instance_id();
        let svc = bus::instance(&inst_id).expect("engine");
        let inst = inst_id.as_str();
        let _restore = RestoreEnvironment(db.clone(), svc.node_environment());
        let (admin, org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&admin, &topic).await;
        let mut wire = bridge_wire(&format!("env-{}", &tag[..8]), &topic);
        wire.kind = "message_log".to_string();
        wire.endpoint_json = r#"{"backend":"sqlite"}"#.to_string();
        wire.auth_json = String::new();
        wire.routes[0].external_json = "{}".to_string();
        let bridge_id = detail_of_response(
            bridge::bridge_create_v1(&admin, inst, wire, false)
                .await
                .expect("create the journal"),
        )
        .bridge_id;

        // A database of this test: it counts the connections made to it and
        // closes each at once.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let port = listener.local_addr().expect("address").port();
        let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = accepted.clone();
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(socket);
            }
        });
        {
            let conn = db.write().expect("db");
            conn.execute(
                "UPDATE bus_bridges SET endpoint_json = ?1, auth_json = ?2 WHERE bridge_id = ?3",
                rusqlite::params![
                    format!(
                        r#"{{"backend":"postgres","hosts":["127.0.0.1"],"port":{port},"database":"journal","allow_unencrypted":true}}"#
                    ),
                    r#"{"mechanism":"scram_sha_256","username":"svc"}"#,
                    bridge_id
                ],
            )
            .expect("point the journal at the listener");
        }
        crate::bus::bridge::store::secret_set(
            &db,
            &admin.state.settings_cipher,
            inst,
            &org,
            &bridge_id,
            "password",
            crate::bus::bridge::model::BridgeSecret::new("journal-pw".to_string()),
            crate::bus::bridge::store::Actor {
                user_id: None,
                node_id: None,
            },
        )
        .expect("the password");
        let set_environments = |node: NodeEnvironment, bridge: &str| {
            crate::services::environment::set_node_environment(&db, node).expect("node env");
            svc.invalidate_environment_cache();
            let conn = db.write().expect("db");
            conn.execute(
                "UPDATE bus_bridges SET environment = ?1 WHERE bridge_id = ?2",
                rusqlite::params![bridge, bridge_id],
            )
            .expect("bridge env");
        };

        let reader_id = format!("u-env-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &reader_id, &["bus.log", "bus.read"]);
        let reader = handler_ctx(db.clone(), org_context(&org, &reader_id, &[]));
        let mut relayed = reader.clone();
        relayed.origin = crate::dispatch::RequestOrigin::Forwarded {
            origin_node_id: "node-x".to_string(),
        };
        let request = BusPayload::LogQueryRequest {
            bridge_id: bridge_id.clone(),
            topic: None,
            from_ms: None,
            to_ms: None,
            partition: None,
            offset: None,
            correlation_id: None,
            key: None,
            payload_state: None,
            limit: 0,
            direction: String::new(),
            cursor: None,
            include_content: false,
        };
        let dir = tempfile::tempdir().unwrap();
        let resource = format!("bridge:{bridge_id}");
        let browse = |who: &HandlerContext| {
            let (who, path, request) = (who.clone(), dir.path().to_path_buf(), request.clone());
            async move {
                let gate = log::gate_log(&who, inst).expect("bus.log holder passes");
                log::log_query_at(&who, &gate, inst, &request, &path).await
            }
        };

        for (node, bridge) in [
            (NodeEnvironment::Prod, "dev"),
            (NodeEnvironment::Dev, "prod"),
        ] {
            set_environments(node, bridge);
            let refused = browse(&reader).await.expect_err("another environment");
            assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied, "{refused:?}");
            assert!(
                refused.message.starts_with("bus.log_environment_mismatch"),
                "{}",
                refused.message
            );
            let on_behalf = crate::code_studio::remote_proxy::with_remote_origin(
                "verified-test-assertion".to_string(),
                browse(&relayed),
            )
            .await
            .expect_err("another environment, on behalf of another node");
            assert!(
                on_behalf
                    .message
                    .starts_with("bus.log_environment_mismatch"),
                "{}",
                on_behalf.message
            );
        }
        assert!(
            audit_rows(&db, "bus.log.browse", &resource).is_empty(),
            "refused before the audit row, the secret and the connection"
        );
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0);

        // The same journal in the node's environment does reach its database:
        // the count above would have seen a connection.
        set_environments(NodeEnvironment::Dev, "dev");
        let _ = browse(&reader).await;
        assert_eq!(audit_rows(&db, "bus.log.browse", &resource).len(), 1);
        assert!(accepted.load(std::sync::atomic::Ordering::SeqCst) >= 1);
        server.abort();

        // An explicit forward of a browse to a node that does not vet the rows
        // (here: no mesh, so no node advertises it) is refused before anything
        // is sent.
        let bytes = tentaflow_protocol::cbor::encode(&tentaflow_protocol::MessageBody::BusBody(
            tentaflow_protocol::bus::BusEnvelope {
                instance_id: inst.to_string(),
                payload: request.clone(),
            },
        ))
        .expect("encode");
        let refused = crate::dispatch::app_route::forward_to_node(&reader, "node-old", bytes)
            .await
            .expect_err("no vetting executor");
        assert_eq!(refused.code, ProtocolErrorCode::NotAvailable);
        assert!(
            refused.message.starts_with("bus.log_node_unsupported"),
            "{}",
            refused.message
        );
    }

    /// Decision 12 at the save: a journal route that stores content needs a
    /// read rule that hides something, or the confirmation "store the full
    /// content", which is audited.
    /// TB-05 G1: the PostgreSQL connection of the shared statistics history is
    /// a journal bridge that exists, is on PostgreSQL and is of this node's
    /// environment; only a platform administrator saves it, the generic
    /// settings write cannot, and a save is audited.
    #[tokio::test]
    async fn the_statistics_settings_accept_only_a_usable_postgres_journal() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (admin, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&admin, &topic).await;
        let journal = |name: String, endpoint: &str, auth: &str| {
            let mut wire = bridge_wire(&name, &topic);
            wire.kind = "message_log".to_string();
            wire.endpoint_json = endpoint.to_string();
            wire.auth_json = auth.to_string();
            wire.routes[0].external_json = "{}".to_string();
            wire
        };
        let file = journal(format!("sf-{}", &tag[..8]), r#"{"backend":"sqlite"}"#, "");
        let file = detail_of_response(
            bridge::bridge_create_v1(&admin, inst, file, false)
                .await
                .expect("create the file journal"),
        )
        .bridge_id;
        let postgres = journal(
            format!("sp-{}", &tag[..8]),
            r#"{"backend":"postgres","hosts":["db.example"],"port":5432,"database":"logs","allow_unencrypted":true}"#,
            r#"{"mechanism":"scram_sha_256","username":"journal"}"#,
        );
        let postgres = detail_of_response(
            bridge::bridge_create_v1(&admin, inst, postgres, false)
                .await
                .expect("create the PostgreSQL journal"),
        )
        .bridge_id;
        let save = |storage: &str, bridge: Option<&str>| stats::SettingsChange {
            enabled: true,
            storage: storage.to_string(),
            pg_bridge_id: bridge.map(str::to_string),
            minute_retention_hours: 48,
            hour_retention_days: 90,
        };
        let refused = |result: Result<BusPayload, ProtocolError>, code: &str| {
            let error = result.expect_err(code);
            assert_eq!(error.message, format!("bus.stats_invalid_settings: {code}"));
        };

        // Both bridges start in the environment of the node, so that only what
        // each case changes can refuse them.
        let node = crate::services::environment::get_node_environment(&db).as_str();
        let other = if node == "dev" { "prod" } else { "dev" };
        let set_environment = |bridge: &str, environment: &str| {
            db.write()
                .unwrap()
                .execute(
                    "UPDATE bus_bridges SET environment = ?1 WHERE bridge_id = ?2",
                    rusqlite::params![environment, bridge],
                )
                .unwrap();
        };
        set_environment(&file, node);
        set_environment(&postgres, node);

        refused(
            stats::stats_settings_set_v1(&admin, inst, save("postgres", Some("gone"))).await,
            "pg_bridge_missing",
        );
        refused(
            stats::stats_settings_set_v1(&admin, inst, save("postgres", Some(&file))).await,
            "pg_bridge_unusable",
        );
        refused(
            stats::stats_settings_set_v1(&admin, inst, save("sqlite", Some(&file))).await,
            "pg_bridge_unusable",
        );
        set_environment(&postgres, other);
        refused(
            stats::stats_settings_set_v1(&admin, inst, save("postgres", Some(&postgres))).await,
            "pg_bridge_environment_mismatch",
        );
        set_environment(&postgres, node);
        assert!(audit_rows(&db, "bus.stats.settings_update", "stats").is_empty());

        let (mut org_admin, _org, _user) = bridge_session(&db);
        org_admin.session = SessionAuth::UserSession {
            user_id: *uuid::Uuid::new_v4().as_bytes(),
            role: Some("user".to_string()),
        };
        let denied = stats::stats_settings_set_v1(&org_admin, inst, save("sqlite", None))
            .await
            .expect_err("these settings hold for every organization");
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);

        let saved = stats::stats_settings_set_v1(&admin, inst, save("postgres", Some(&postgres)))
            .await
            .expect("save the shared history");
        let BusPayload::StatsSettingsSetResponse { settings } = saved else {
            panic!("unexpected {saved:?}");
        };
        assert_eq!(settings.storage, "postgres");
        let chosen = settings.pg_bridge.expect("the chosen bridge");
        assert_eq!(chosen.bridge_id, postgres);
        assert_eq!(chosen.problem, None);
        assert_eq!(chosen.database, "logs");
        assert_eq!(
            settings.candidates.len(),
            1,
            "the file journal is no candidate"
        );
        let audit = audit_rows(&db, "bus.stats.settings_update", "stats");
        assert_eq!(audit.len(), 1);
        assert!(audit[0].as_deref().unwrap_or_default().contains(&postgres));

        // The generic settings write cannot go around the checks.
        let write =
            MessageBody::SettingsUpdateRequestBody(tentaflow_protocol::SettingsUpdateRequest {
                entries: vec![tentaflow_protocol::SettingEntry {
                    key: crate::metrics::traffic::settings::PG_BRIDGE_KEY.to_string(),
                    value: String::new(),
                    is_secret: false,
                }],
            });
        let refused_write = crate::dispatch::handlers::settings_update(&write, &admin)
            .expect_err("written by its own request only");
        assert!(refused_write.message.contains("stats.pg_bridge"));

        stats::stats_settings_set_v1(&admin, inst, save("sqlite", None))
            .await
            .expect("back to the files");
    }

    /// Round 6 review, B1: the statistics refuse a schema where another table
    /// holds a name they need, so a PostgreSQL journal may not take one (nor
    /// `schema_version`, nor a name made from one), on a new bridge or by a
    /// change of its schema or table. A journal that already writes to such a
    /// table (stored by an earlier build) keeps it through a change of
    /// something else.
    #[tokio::test]
    async fn a_journal_may_not_take_a_name_of_the_traffic_statistics_one_that_has_it_keeps_it() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (admin, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&admin, &topic).await;
        let endpoint = |schema: &str, table: &str, retention: u32| {
            format!(
                r#"{{"backend":"postgres","hosts":["db.example"],"port":5432,"database":"logs","schema":"{schema}","table":"{table}","retention_days":{retention},"allow_unencrypted":true}}"#
            )
        };
        let journal = |name: String, endpoint: String| {
            let mut wire = bridge_wire(&name, &topic);
            wire.kind = "message_log".to_string();
            wire.endpoint_json = endpoint;
            wire.auth_json = r#"{"mechanism":"scram_sha_256","username":"journal"}"#.to_string();
            wire.routes[0].external_json = "{}".to_string();
            wire
        };
        let reserved = |result: Result<BusPayload, ProtocolError>, label: &str| {
            let error = result.expect_err(label);
            assert!(
                error.message.starts_with("bus.bridge_invalid")
                    && error.message.contains("table: ")
                    && error.message.ends_with("(table_reserved)"),
                "{label}: {}",
                error.message
            );
        };
        for table in [
            "traffic_minute",
            "traffic_hour",
            "traffic_stats_minute",
            "traffic_stats_hour",
            "schema_version",
            "traffic_minute_default",
            "traffic_stats_hour_p20261217",
        ] {
            reserved(
                bridge::bridge_create_v1(
                    &admin,
                    inst,
                    journal(format!("r-{}", &tag[..8]), endpoint("tentabus", table, 30)),
                    false,
                )
                .await,
                table,
            );
        }
        let created = detail_of_response(
            bridge::bridge_create_v1(
                &admin,
                inst,
                journal(
                    format!("j-{}", &tag[..8]),
                    endpoint("tentabus", "traffic_minutes", 30),
                ),
                false,
            )
            .await
            .expect("a name the statistics do not need"),
        );

        // An earlier build stored the journal under a name of the statistics.
        let stored = endpoint("tentabus", "traffic_stats_minute", 30);
        db.write()
            .unwrap()
            .execute(
                "UPDATE bus_bridges SET endpoint_json = ?1 WHERE bridge_id = ?2",
                rusqlite::params![stored, created.bridge_id],
            )
            .unwrap();
        let update = |endpoint: String, updated_at_ms: i64| {
            let mut wire = created.config.clone();
            wire.endpoint_json = endpoint;
            bridge::bridge_update_v1(
                &admin,
                inst,
                created.bridge_id.clone(),
                wire,
                updated_at_ms,
                false,
            )
        };
        reserved(
            update(
                endpoint("other", "traffic_stats_minute", 30),
                created.updated_at_ms,
            )
            .await,
            "the same table in another schema is a new table",
        );
        reserved(
            update(
                endpoint("tentabus", "traffic_hour", 30),
                created.updated_at_ms,
            )
            .await,
            "another name of the statistics",
        );
        let kept = detail_of_response(
            update(
                endpoint("tentabus", "traffic_stats_minute", 7),
                created.updated_at_ms,
            )
            .await
            .expect("the journal keeps the table it writes to"),
        );
        let saved: serde_json::Value = serde_json::from_str(&kept.config.endpoint_json).unwrap();
        assert_eq!(saved["table"], "traffic_stats_minute");
        assert_eq!(saved["retention_days"], 7);
    }

    /// TB-08 #22: a PostgreSQL journal without TLS is saved only when its
    /// settings allow it (`endpoint.allow_unencrypted`), on a `dev` node too,
    /// and the leave is audited the moment it is given. Taking it back while
    /// TLS is still off is refused like a new journal without it.
    #[tokio::test]
    async fn a_postgres_journal_without_tls_is_saved_only_when_its_settings_allow_it() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (admin, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&admin, &topic).await;
        let endpoint = |allow: &str| {
            format!(
                r#"{{"backend":"postgres","hosts":["db.example"],"port":5432,"database":"logs"{allow}}}"#
            )
        };
        let journal = |endpoint: String| {
            let mut wire = bridge_wire(&format!("j-{}", &tag[..8]), &topic);
            wire.kind = "message_log".to_string();
            wire.endpoint_json = endpoint;
            wire.auth_json = r#"{"mechanism":"scram_sha_256","username":"journal"}"#.to_string();
            wire.routes[0].external_json = "{}".to_string();
            wire
        };
        let refused = |result: Result<BusPayload, ProtocolError>, code: &str, label: &str| {
            let error = result.expect_err(label);
            assert!(
                error.message.starts_with("bus.bridge_invalid")
                    && error.message.ends_with(&format!("({code})")),
                "{label}: {}",
                error.message
            );
        };
        for (allow, label) in [
            ("", "no setting"),
            (r#","allow_unencrypted":false"#, "not allowed"),
        ] {
            refused(
                bridge::bridge_create_v1(&admin, inst, journal(endpoint(allow)), false).await,
                "unencrypted_not_allowed",
                label,
            );
        }
        refused(
            bridge::bridge_create_v1(
                &admin,
                inst,
                journal(endpoint(r#","allow_unencrypted":"yes""#)),
                false,
            )
            .await,
            "setting_invalid",
            "a text where true or false goes",
        );

        let created = detail_of_response(
            bridge::bridge_create_v1(
                &admin,
                inst,
                journal(endpoint(r#","allow_unencrypted":true"#)),
                false,
            )
            .await
            .expect("an allowed journal without TLS"),
        );
        let resource = format!("bridge:{}", created.bridge_id);
        assert_eq!(
            audit_rows(&db, "bus.bridge.unencrypted_confirmed", &resource).len(),
            1,
            "the leave is audited with the journal it was given to"
        );

        let mut wire = created.config.clone();
        wire.endpoint_json = endpoint(r#","allow_unencrypted":false"#);
        refused(
            bridge::bridge_update_v1(
                &admin,
                inst,
                created.bridge_id.clone(),
                wire,
                created.updated_at_ms,
                false,
            )
            .await,
            "unencrypted_not_allowed",
            "the leave taken back while TLS is off",
        );
    }

    /// The four rows, the recording switch and the audit entry are one write:
    /// when the fourth row or the audit entry cannot be written, every value
    /// stays as it was and nothing is recorded as changed.
    #[tokio::test]
    async fn the_statistics_settings_are_saved_with_their_audit_or_not_at_all() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (admin, _org, _user) = bridge_session(&db);
        let save = |enabled: bool, minute_retention_hours: u32| stats::SettingsChange {
            enabled,
            storage: "sqlite".to_string(),
            pg_bridge_id: None,
            minute_retention_hours,
            hour_retention_days: 90,
        };
        stats::stats_settings_set_v1(&admin, inst, save(true, 48))
            .await
            .expect("the first save");
        let rows = || {
            crate::metrics::traffic::settings::KEYS
                .map(|key| repository::get_setting(&db, key).expect("read a setting"))
        };
        let audits = || audit_rows(&db, "bus.stats.settings_update", "stats").len();
        let (before, audited) = (rows(), audits());

        for refusal in [
            "CREATE TRIGGER refuse_save BEFORE INSERT ON settings \
             WHEN NEW.key = 'stats.pg_bridge' \
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
            "CREATE TRIGGER refuse_save BEFORE INSERT ON audit_log \
             WHEN NEW.action = 'bus.stats.settings_update' \
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        ] {
            db.write().unwrap().execute_batch(refusal).unwrap();
            let error = stats::stats_settings_set_v1(&admin, inst, save(false, 72))
                .await
                .expect_err("a save that cannot be completed");
            assert_eq!(error.message, "bus.db_error: bus.stats_settings");
            assert_eq!(rows(), before, "{refusal}");
            assert_eq!(audits(), audited, "{refusal}");
            db.write()
                .unwrap()
                .execute_batch("DROP TRIGGER refuse_save")
                .unwrap();
        }

        stats::stats_settings_set_v1(&admin, inst, save(false, 72))
            .await
            .expect("the save once nothing refuses it");
        assert_ne!(rows(), before);
        assert_eq!(audits(), audited + 1);
    }

    #[tokio::test]
    async fn a_journal_route_that_stores_content_needs_a_rule_or_the_confirmation() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let topic = format!("t.{tag}");
        make_topic(&ctx, &topic).await;
        let wire = |name: &str, external: &str| {
            let mut wire = bridge_wire(name, &topic);
            wire.kind = "message_log".to_string();
            wire.endpoint_json = r#"{"backend":"sqlite"}"#.to_string();
            wire.auth_json = String::new();
            wire.routes[0].external_json = external.to_string();
            wire
        };
        let confirmed = |on: &str| {
            format!(r#"{{"content_mode":"content_masked","store_full_content_topic":"{on}"}}"#)
        };

        let refused = bridge::bridge_create_v1(
            &ctx,
            inst,
            wire(
                &format!("jr-{}", &tag[..8]),
                r#"{"content_mode":"content_masked"}"#,
            ),
            false,
        )
        .await
        .expect_err("no rule and no confirmation");
        assert!(
            refused.message.starts_with("bus.bridge_content_needs_rule"),
            "{}",
            refused.message
        );

        let name = format!("jc-{}", &tag[..8]);
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, wire(&name, &confirmed(&topic)), false)
                .await
                .expect("the confirmation lets the route save"),
        );
        let resource = format!("bridge:{}", created.bridge_id);
        let audit = audit_rows(&db, "bus.bridge.full_content_confirmed", &resource);
        assert_eq!(audit.len(), 1, "the confirmation is audited");
        assert!(audit[0].as_deref().unwrap_or_default().contains(&topic));

        // The confirmation is for one topic: a route moved to another keeps none
        // until the other is named, and that is audited.
        let moved_to = format!("m.{tag}");
        make_topic(&ctx, &moved_to).await;
        let mut route = created.config.routes[0].clone();
        route.topic = moved_to.clone();
        let refused = bridge::bridge_route_set_v1(
            &ctx,
            inst,
            created.bridge_id.clone(),
            route.clone(),
            created.updated_at_ms,
        )
        .await
        .expect_err("the confirmation names the old topic");
        assert!(
            refused.message.contains("full_content_topic_mismatch"),
            "{}",
            refused.message
        );
        route.external_json = confirmed(&moved_to);
        bridge::bridge_route_set_v1(
            &ctx,
            inst,
            created.bridge_id.clone(),
            route,
            created.updated_at_ms,
        )
        .await
        .expect("confirmed for the new topic");
        for action in [
            "bus.bridge.full_content_confirmed",
            "bus.bridge.content_mode",
        ] {
            let audit = audit_rows(&db, action, &resource);
            assert_eq!(audit.len(), 2, "{action}");
            let last = audit[1].clone().unwrap_or_default();
            assert!(
                last.contains(&format!("topic={moved_to} previous_topic={topic}")),
                "{action}: {last}"
            );
        }
    }

    /// TB-05 S4-fix W1: what a journal route stores is audited in the
    /// transaction of the change: a change whose audit row cannot be written is
    /// not stored, and a stored change whose key rights fail afterwards is
    /// audited all the same.
    #[tokio::test]
    async fn a_journal_decision_is_audited_with_the_change_that_stores_it() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (ctx, _org, _user) = bridge_session(&db);
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let (topic, moved_to) = (format!("t.{tag}"), format!("m.{tag}"));
        make_topic(&ctx, &topic).await;
        make_topic(&ctx, &moved_to).await;
        let confirmed = |on: &str| {
            format!(r#"{{"content_mode":"content_masked","store_full_content_topic":"{on}"}}"#)
        };
        let mut wire = bridge_wire(&format!("jw-{}", &tag[..8]), &topic);
        wire.kind = "message_log".to_string();
        wire.endpoint_json = r#"{"backend":"sqlite"}"#.to_string();
        wire.auth_json = String::new();
        wire.routes[0].external_json = confirmed(&topic);
        let created = detail_of_response(
            bridge::bridge_create_v1(&ctx, inst, wire, false)
                .await
                .expect("create the journal"),
        );
        let resource = format!("bridge:{}", created.bridge_id);
        let confirmations = || audit_rows(&db, "bus.bridge.full_content_confirmed", &resource);
        assert_eq!(confirmations().len(), 1);
        let stored_topic = || {
            let (ctx, bridge_id) = (ctx.clone(), created.bridge_id.clone());
            async move {
                let stored = bridge::bridge_get_v1(&ctx, inst, bridge_id)
                    .await
                    .expect("get");
                detail_of_response(stored).config.routes[0].topic.clone()
            }
        };
        let sql = |statement: &str| db.write().unwrap().execute_batch(statement).unwrap();
        let mut route = created.config.routes[0].clone();
        route.topic = moved_to.clone();
        route.external_json = confirmed(&moved_to);

        sql(
            "CREATE TRIGGER test_decision_audit_down BEFORE INSERT ON audit_log \
             WHEN NEW.action = 'bus.bridge.full_content_confirmed' \
             BEGIN SELECT RAISE(ABORT, 'the audit is down'); END;",
        );
        let refused = bridge::bridge_route_set_v1(
            &ctx,
            inst,
            created.bridge_id.clone(),
            route.clone(),
            created.updated_at_ms,
        )
        .await;
        sql("DROP TRIGGER test_decision_audit_down;");
        refused.expect_err("no audit row, no change");
        assert_eq!(stored_topic().await, topic);
        assert_eq!(confirmations().len(), 1);

        sql(&format!(
            "CREATE TRIGGER test_key_rights_down BEFORE INSERT ON resource_permissions \
             WHEN NEW.subject_id = '{}' \
             BEGIN SELECT RAISE(ABORT, 'the rights are down'); END;",
            created.key_uid
        ));
        let failed = bridge::bridge_route_set_v1(
            &ctx,
            inst,
            created.bridge_id.clone(),
            route,
            created.updated_at_ms,
        )
        .await;
        sql("DROP TRIGGER test_key_rights_down;");
        failed.expect_err("the key rights fail after the change is stored");
        assert_eq!(stored_topic().await, moved_to);
        let audit = confirmations();
        assert_eq!(audit.len(), 2, "the stored decision is audited");
        let last = audit[1].clone().unwrap_or_default();
        assert!(
            last.contains(&format!("topic={moved_to} previous_topic={topic}")),
            "{last}"
        );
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

    // ---- M5-0e review fixes -------------------------------------------------

    // ---- TB-05 S4: traffic statistics ---------------------------------------

    /// The query and the stream show a caller only the topics they may read,
    /// the first live answer of the stream has its series, and a stream whose
    /// connection is gone leaves its hub.
    #[tokio::test]
    async fn traffic_statistics_hide_unreadable_topics_and_a_stream_ends_with_its_connection() {
        use crate::dispatch::subscription::{
            SubscriptionEvent, SubscriptionKey, SubscriptionRegistry,
        };
        use std::time::Duration;
        use tentaflow_protocol::bus::{BusStatsLiveWire, BusStatsScopeWire, StatsRowWire};

        let (_guard, db) = bus_fixture();
        crate::metrics::traffic::service::install_test_store();
        let (admin, org_id, user_id) = admin_session(&db);
        let inst = fixture_instance_id();
        let open = format!("open.{}", uuid::Uuid::new_v4().simple());
        let closed = format!("closed.{}", uuid::Uuid::new_v4().simple());
        for topic in [&open, &closed] {
            make_topic(&admin, topic).await;
            publish_records(&admin, topic, vec![("x".to_string(), bus::now_ms())]).await;
        }
        acl_set_v1(
            &admin,
            inst.as_str(),
            closed.clone(),
            "user".to_string(),
            user_id.clone(),
            "deny".to_string(),
            "read".to_string(),
        )
        .await
        .expect("acl set");
        // A stream reads the membership again for every event.
        seed_org_member(&db, &org_id, &user_id);
        let ctx = handler_ctx(db, org_context(&org_id, &user_id, &[]));
        let subjects = |rows: &[StatsRowWire]| -> Vec<String> {
            rows.iter().map(|r| r.subject[0].clone()).collect()
        };
        let scope = BusStatsScopeWire {
            kinds: vec!["publish".to_string()],
            series: true,
            ..Default::default()
        };

        let now = bus::now_ms();
        let BusPayload::StatsQueryResponse { answer } = stats::stats_query_v1(
            &ctx,
            inst.as_str(),
            scope.clone(),
            now - 3_600_000,
            now + 60_000,
        )
        .await
        .expect("query") else {
            panic!("unexpected response");
        };
        assert_eq!(subjects(&answer.rows), [open.clone()]);
        assert!(!answer.series.is_empty());
        assert!(answer.series.iter().all(|p| p.subject[0] == open));
        assert_eq!((answer.topics_visible, answer.topics_total), (1, 2));

        let registry = SubscriptionRegistry::new();
        let (sub, mut rx) = registry.create(SubscriptionKey::new(7, 7), None);
        stats::bus_stats_subscribe_handler(
            MessageBody::BusBody(tentaflow_protocol::BusEnvelope {
                instance_id: inst.as_str().to_string(),
                payload: BusPayload::StatsSubscribeRequest {
                    interval_ms: 1000,
                    overview: true,
                    live: Some(BusStatsLiveWire {
                        scope,
                        window_ms: 0,
                    }),
                },
            }),
            ctx,
            sub,
        );
        // The overview goes out as soon as it is made, the live answer when
        // its question is answered: every event has the overview, and one of
        // the first has both. Every event says when its overview was made,
        // which is not when the event was (that is the live answer's time
        // when there is one), so a screen tells a repeated overview from a
        // new one.
        let (snapshot, live) = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let event = rx.recv().await.expect("open stream");
                let SubscriptionEvent::Chunk(MessageBody::BusBody(envelope)) = event else {
                    panic!("unexpected {event:?}");
                };
                let BusPayload::StatsEvent {
                    at_ms,
                    snapshot,
                    live,
                    snapshot_at_ms,
                    ..
                } = envelope.payload
                else {
                    panic!("unexpected payload");
                };
                assert!(snapshot.is_some(), "an event without the overview");
                let made = snapshot_at_ms.expect("when the overview was made");
                if live.is_none() {
                    assert_eq!(made, at_ms, "an event of the overview alone");
                } else {
                    assert!(made <= at_ms, "an overview made after its event");
                    return (snapshot, live);
                }
            }
        })
        .await
        .expect("an event with the live answer in time");
        let shown: Vec<String> = snapshot
            .expect("overview")
            .topics
            .into_iter()
            .map(|t| t.topic)
            .collect();
        assert_eq!(shown, [open.clone()]);
        let live = live.expect("live rows");
        assert_eq!(subjects(&live.rows), [open.clone()]);
        // TB-08 #7: the first live answer of a stream has the series of its
        // rows, not only the answers after it.
        assert!(!live.series.is_empty(), "the first live answer has no series");
        assert!(live.series.iter().all(|p| p.subject[0] == open));

        assert_eq!(stats::watchers_of(&org_id, inst.as_str()), 1);
        drop(rx);
        tokio::time::timeout(Duration::from_secs(10), async {
            while stats::watchers_of(&org_id, inst.as_str()) != 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the stream task ends");
    }

    /// A user with `bus.read` on the shared instance and the org role
    /// `role_id` in a fresh organization, which has no topic there yet:
    /// `(ctx, org_id)`.
    fn stats_member(db: &DbPool, role_id: &str) -> (HandlerContext, String) {
        let user_id = format!("u-stats-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(db, &user_id, &["bus.read"]);
        seed_org_role(db, &org_id, &user_id, role_id);
        let perms: &[&str] = if role_id == "role-org-admin" {
            &["org.admin"]
        } else {
            &[]
        };
        let ctx = handler_ctx(db.clone(), org_context(&org_id, &user_id, perms));
        (ctx, org_id)
    }

    /// A flow with a `bus_consume` node per `(instance, topic)`, and one run of
    /// it counted for `org_id` under the binding a run of that definition gets.
    /// Its id.
    fn flow_with_traffic(db: &DbPool, org_id: &str, refs: &[(&str, &str)]) -> String {
        let nodes: Vec<serde_json::Value> = refs
            .iter()
            .enumerate()
            .map(|(n, (instance, topic))| {
                serde_json::json!({
                    "id": format!("n{n}"),
                    "type": "bus_consume",
                    "config": { "instance_id": instance, "topic": topic },
                })
            })
            .collect();
        let flow_json = serde_json::json!({ "nodes": nodes, "edges": [] }).to_string();
        let name = format!("flow-{}", uuid::Uuid::new_v4().simple());
        let id = crate::db::repository::create_flow(
            db,
            &crate::db::models::FlowParams {
                name: &name,
                description: None,
                is_default: false,
                service_type: None,
                flow_json: &flow_json,
                status: "active",
                published_model_name: None,
                actor_user_id: None,
            },
        )
        .expect("flow");
        let binding = serde_json::from_str::<crate::flow_engine::types::FlowDefinition>(&flow_json)
            .expect("definition")
            .stats_binding();
        crate::metrics::traffic::recorder()
            .cell(
                crate::metrics::traffic::TrafficKind::Flow,
                "",
                org_id,
                &crate::metrics::traffic::subject(&[&id, "manual", &binding]),
            )
            .record_call(1, 10, Some(100), false);
        id
    }

    fn flow_scope() -> tentaflow_protocol::bus::BusStatsScopeWire {
        tentaflow_protocol::bus::BusStatsScopeWire {
            kinds: vec!["flow".to_string()],
            ..Default::default()
        }
    }

    /// The flows of rows, each once.
    fn flow_ids(rows: &[tentaflow_protocol::bus::StatsRowWire]) -> Vec<String> {
        let mut ids: Vec<String> = rows.iter().map(|r| r.subject[0].clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Opens a statistics stream of the shared instance: the overview, or the
    /// live answer of `live` when given.
    fn stats_stream(
        registry: &crate::dispatch::subscription::SubscriptionRegistry,
        key: crate::dispatch::subscription::SubscriptionKey,
        ctx: HandlerContext,
        live: Option<tentaflow_protocol::bus::BusStatsScopeWire>,
        capacity: usize,
    ) -> (
        std::sync::Arc<crate::dispatch::subscription::Subscription>,
        tokio::sync::mpsc::Receiver<crate::dispatch::subscription::SubscriptionEvent>,
    ) {
        let (sub, rx) = registry.create_with_capacity(key, None, capacity);
        stats::bus_stats_subscribe_handler(
            MessageBody::BusBody(tentaflow_protocol::BusEnvelope {
                instance_id: fixture_instance_id().as_str().to_string(),
                payload: BusPayload::StatsSubscribeRequest {
                    interval_ms: 1000,
                    overview: live.is_none(),
                    live: live.map(|scope| tentaflow_protocol::bus::BusStatsLiveWire {
                        scope,
                        window_ms: 0,
                    }),
                },
            }),
            ctx,
            sub.clone(),
        );
        (sub, rx)
    }

    /// The live answer of the next event of a stream, or the message of the
    /// error it ended with.
    async fn next_stats_event(
        rx: &mut tokio::sync::mpsc::Receiver<crate::dispatch::subscription::SubscriptionEvent>,
    ) -> Result<Option<tentaflow_protocol::bus::BusStatsAnswerWire>, String> {
        use crate::dispatch::subscription::SubscriptionEvent;
        let event = tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
            .await
            .expect("an event in time")
            .expect("open stream");
        match event {
            SubscriptionEvent::Chunk(MessageBody::BusBody(envelope)) => match envelope.payload {
                BusPayload::StatsEvent { live, .. } => Ok(live),
                other => panic!("unexpected {other:?}"),
            },
            SubscriptionEvent::End(Some(MessageBody::Error(e))) | SubscriptionEvent::Error(e) => {
                Err(e.message)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// TB-05 S4-fix B2: a flow names topics of instances. On an instance with
    /// no topic in the organization - where a caller reads "every" topic - a
    /// flow of another instance stays hidden from the query and the stream,
    /// and a flow with no bus node is shown to an org admin only.
    #[tokio::test]
    async fn a_flow_of_another_instance_is_hidden_on_an_empty_instance() {
        use crate::dispatch::subscription::{SubscriptionKey, SubscriptionRegistry};

        let (_guard, db) = bus_fixture();
        crate::metrics::traffic::service::install_test_store();
        let inst = fixture_instance_id();
        let (reader, org_id) = stats_member(&db, "role-supervisor");
        let admin_id = format!("u-stats-{}", uuid::Uuid::new_v4());
        seed_bus_permissions(&db, &admin_id, &["bus.read"]);
        seed_org_role(&db, &org_id, &admin_id, "role-org-admin");
        let admin = handler_ctx(db.clone(), org_context(&org_id, &admin_id, &["org.admin"]));
        // Its topic is on another instance: shown to nobody here.
        flow_with_traffic(&db, &org_id, &[("inst-b", "orders")]);
        let no_bus = flow_with_traffic(&db, &org_id, &[]);

        let now = bus::now_ms();
        for (ctx, expected) in [(&reader, vec![]), (&admin, vec![no_bus.clone()])] {
            let BusPayload::StatsQueryResponse { answer } = stats::stats_query_v1(
                ctx,
                inst.as_str(),
                flow_scope(),
                now - 3_600_000,
                now + 60_000,
            )
            .await
            .expect("query") else {
                panic!("unexpected response");
            };
            assert_eq!(answer.topics_total, 0);
            assert_eq!(flow_ids(&answer.rows), expected);
        }

        let registry = SubscriptionRegistry::new();
        for (n, (ctx, expected)) in [(reader, vec![]), (admin, vec![no_bus])]
            .into_iter()
            .enumerate()
        {
            let key = SubscriptionKey::new(1, n as u64);
            let (_sub, mut rx) = stats_stream(&registry, key, ctx, Some(flow_scope()), 16);
            let live = next_stats_event(&mut rx).await.expect("an event");
            assert_eq!(flow_ids(&live.expect("live rows").rows), expected);
        }
    }

    /// TB-05 S4-fix W2: a stream reads its caller's org role and membership
    /// again for every event, `bus.read` granted all along: a demoted admin
    /// stops seeing what only an admin sees, and a caller removed from the
    /// organization loses the stream.
    #[tokio::test]
    async fn a_stream_follows_the_org_role_and_the_membership_of_its_caller() {
        use crate::dispatch::subscription::{SubscriptionKey, SubscriptionRegistry};

        let (_guard, db) = bus_fixture();
        crate::metrics::traffic::service::install_test_store();
        let (ctx, org_id) = stats_member(&db, "role-org-admin");
        let user_id = ctx.org_context.as_ref().unwrap().user_id.clone();
        let no_bus = flow_with_traffic(&db, &org_id, &[]);
        let registry = SubscriptionRegistry::new();
        let key = SubscriptionKey::new(1, 1);
        let (_sub, mut rx) = stats_stream(&registry, key, ctx, Some(flow_scope()), 16);
        let live = next_stats_event(&mut rx).await.expect("an event");
        assert_eq!(flow_ids(&live.expect("live rows").rows), [no_bus]);

        let membership = |sql: &str| {
            db.write()
                .unwrap()
                .execute(sql, rusqlite::params![org_id, user_id])
                .unwrap();
        };
        membership(
            "UPDATE org_memberships SET role_id = 'role-supervisor' \
             WHERE org_id = ?1 AND user_id = ?2",
        );
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !next_stats_event(&mut rx)
                .await
                .expect("an event")
                .expect("live rows")
                .rows
                .is_empty()
            {}
        })
        .await
        .expect("the demoted caller stops seeing the flow");

        membership("DELETE FROM org_memberships WHERE org_id = ?1 AND user_id = ?2");
        let ended = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if let Err(message) = next_stats_event(&mut rx).await {
                    return message;
                }
            }
        })
        .await
        .expect("the stream ends");
        assert!(ended.starts_with("bus.stats_membership_revoked"), "{ended}");
    }

    /// TB-05 S4-fix W3: a cancel ends a stream even when its notice does not
    /// fit into the full channel of a slow writer, and a stream whose
    /// instance stays gone ends with an error instead of waiting for ever.
    #[tokio::test]
    async fn a_stream_ends_on_a_cancel_into_a_full_channel_and_when_its_instance_is_gone() {
        use crate::dispatch::subscription::{SubscriptionKey, SubscriptionRegistry};
        use std::time::Duration;

        let (_guard, db) = bus_fixture();
        crate::metrics::traffic::service::install_test_store();
        let inst = fixture_instance_id();
        let registry = SubscriptionRegistry::new();

        let (ctx, org_id) = stats_member(&db, "role-supervisor");
        let key = SubscriptionKey::new(1, 1);
        let (sub, rx) = stats_stream(&registry, key, ctx, None, 1);
        tokio::time::timeout(Duration::from_secs(30), async {
            // The first event fills the channel nobody reads.
            while sub.tx.capacity() > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the channel fills");
        assert_eq!(stats::watchers_of(&org_id, inst.as_str()), 1);
        assert!(registry.cancel(key));
        tokio::time::timeout(Duration::from_secs(10), async {
            while stats::watchers_of(&org_id, inst.as_str()) != 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a cancelled stream leaves its hub");
        drop(rx);

        let (ctx, org_id) = stats_member(&db, "role-supervisor");
        let (_sub, mut rx) = stats_stream(&registry, SubscriptionKey::new(1, 2), ctx, None, 16);
        next_stats_event(&mut rx).await.expect("an event");
        let hub = (org_id.clone(), inst.as_str().to_string());
        stats::pretend_gone().lock().insert(hub.clone());
        let ended = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Err(message) = next_stats_event(&mut rx).await {
                    return message;
                }
            }
        })
        .await;
        stats::pretend_gone().lock().remove(&hub);
        let ended = ended.expect("the stream ends");
        assert!(ended.starts_with("bus.stats_instance_gone"), "{ended}");
        assert_eq!(stats::watchers_of(&org_id, inst.as_str()), 0);
    }

    /// TB-05 S4-fix D4: the SQL of the shared statistics history is given to
    /// the Admin of bridges only (`bus.bridge` and the org Admin role), and
    /// never with a quoted schema or role.
    #[tokio::test]
    async fn the_statistics_script_needs_the_bridge_admin_and_plain_names() {
        let (_guard, db) = bus_fixture();
        let inst = fixture_instance_id();
        let inst = inst.as_str();
        let (org_admin, _org) = stats_member(&db, "role-org-admin");
        let bridges_id = format!("u-stats-{}", uuid::Uuid::new_v4());
        let org_id = seed_bus_permissions(&db, &bridges_id, &["bus.read", "bus.bridge"]);
        let bridges_only = handler_ctx(db.clone(), org_context(&org_id, &bridges_id, &[]));
        for caller in [&org_admin, &bridges_only] {
            let denied = stats::stats_external_script_v1(caller, inst, "", "stats_writer")
                .await
                .expect_err("not the Admin of bridges");
            assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied, "{denied:?}");
        }

        let (admin, _org, _user) = bridge_session(&db);
        stats::stats_external_script_v1(&admin, inst, "", "stats_writer")
            .await
            .expect("the script");
        for (schema, role) in [("stats\"; DROP", "stats_writer"), ("", "reader\"; DROP")] {
            let refused = stats::stats_external_script_v1(&admin, inst, schema, role)
                .await
                .expect_err("a quoted name");
            assert!(
                refused.message.starts_with("bus.bridge_invalid"),
                "{}",
                refused.message
            );
        }
    }
}
