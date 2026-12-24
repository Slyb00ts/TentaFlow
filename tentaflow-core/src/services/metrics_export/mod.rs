// =============================================================================
// File: services/metrics_export/mod.rs - Zabbix metrics exporter (Z5)
// =============================================================================
//
// Collects a snapshot of THIS node's operational metrics - CPU/RAM/GPU/fs
// from `mesh::node_info_collector` (the same source the mesh heartbeat uses
// for itself), request/token counters from `RouterMetrics`, service and
// flow-execution counts from SQLite, and this node's own mesh visibility from
// `MeshPeerStore` - and serves them at `GET /v1/metrics/zabbix`.
//
// Format decision: Zabbix HTTP agent, `key value\n` per line - the simpler of
// the two options `ZADANIA.md` left open. Metric names use `tentaflow_*`
// (underscores, not dots): this is what makes the body a REAL label-less
// Prometheus exposition (Prometheus metric names are `[a-zA-Z_:][a-zA-Z0-9_:]*`
// - dots are not legal there), so `assets/zabbix-template.xml` can split it
// into per-metric dependent items with the built-in "Prometheus pattern"
// preprocessing step instead of a bespoke parser. An earlier revision used
// dotted keys and shipped a template that silently matched nothing - fixed
// per code review (P1.1). The JSON trapper protocol was intentionally NOT
// implemented - it needs `zabbix_sender` push semantics this pull endpoint
// does not have; revisit if CMC monitoring needs push-based delivery instead
// of HTTP-agent polling.
//
// Per-node scope decision: each node exposes ONLY its own metrics, never
// mesh peers' - Zabbix is expected to poll every node individually (one
// Zabbix host per TentaFlow node), mirroring the per-node design of
// `HeartbeatMetrics` in `mesh/peer_store.rs`. `collect()` reads local system
// state directly rather than aggregating `MeshPeerStore` peer rows (those
// describe OTHER nodes as last observed over mesh, which would silently go
// stale and is not this node's own health); `MeshPeerStore::seed_local` also
// puts THIS node's own row in that store, so `collect()` excludes
// `local_node_id` from the peer counts it does report (mesh visibility of
// others), or it would count the node against itself (P2.1).
//
// `tentaflow_fs_*` reports usage of the whole filesystem mounted under
// `TENTAFLOW_HOME`, not TentaFlow's own footprint on it (other data can share
// that mount) - named `fs`, not `disk`, so a dashboard doesn't read it as
// "how much disk TentaFlow uses" (P1.1 review note).
//
// Auth: `Authorization: Bearer <monitoring_zabbix_token>` on the METRICS route
// only, compared constant-time (`subtle::ConstantTimeEq`, same pattern as
// `services/signed_urls/issuer.rs`). This is NOT the `/v1` API-key gate - a
// Zabbix agent has no session and no `api_keys` row, so `identity_for_api_key`
// does not apply here. The TEMPLATE route (`/v1/metrics/zabbix/template`) is
// deliberately UNAUTHENTICATED (P2.3, coordinator decision): it is a static
// asset with no secrets baked in (the `{$TENTAFLOW.METRICS.TOKEN}` macro ships
// empty), so the UI can offer a plain `<a href download>` without having to
// smuggle the token into a query string. Both routes still fail-closed on
// `monitoring_zabbix_enabled` being off (404 - the route does not exist) and
// both are rate-limited (`api::rate_limit::rate_limiter()`) before anything
// else runs. A decrypt failure reading `monitoring_zabbix_token` (as opposed
// to it simply being unset) is logged via `warn!` - most likely a legacy
// plaintext value predating `SettingsCipher` - without ever logging the token
// itself; the request is still rejected either way (fail-closed).
//
// `handle_request` does blocking I/O throughout (rusqlite via `db.read()`,
// `SettingsCipher::decrypt`, `sysinfo` refreshes, a filesystem stat) and must
// be called from `tokio::task::spawn_blocking` by the HTTP layer - see the
// call site in `api/unified_server.rs` (pattern: `api/model_bundle.rs`'s
// `sha256_file_hex`, `api/dashboard/ws_binary.rs:380-386`).
//
// Known gap: `ZADANIA.md` also asks this collector to surface "sync ledger
// open conflicts". The ledger (`sync::ledger::FjallSyncLedgerStore`) is owned
// by `sync::runtime` and is not threaded through `start_unified_server`, and
// wiring that in touches files reserved for the parallel sync/mesh work in
// this batch. Left out of the snapshot rather than faked - add a
// `flow`-style `conflicts_open` field once a ledger handle is reachable here.
//
// `tentaflow_bus_*` is the ONE label-bearing exception to the label-less rule
// above (plan-app-platform §3.7): TentaBus is `singleton = false`, so a node
// can run several fully isolated instances at once, and this exporter must
// never fold two instances' counters into one number (that would be exactly
// the cross-instance data mixing the whole conversion exists to prevent).
// Every `tentaflow_bus_*` sample therefore carries a `bus_instance="<id>"`
// label and is repeated once per entry of `bus::running_instances()` - zero
// instances running emits none of these lines at all, never a zero-valued
// line attributed to no instance. The label is named `bus_instance`, not
// `instance`: Prometheus reserves `instance` for its own scrape-time
// relabeling (`host:port` of the target), and a metric shipping its own
// `instance` label collides with that convention. See `collect_bus_metrics`
// for how the per-instance rollups are built and `format_zabbix` for how the
// label is rendered. The shipped `assets/zabbix-template.xml` finds the
// instances with a low-level discovery rule over the lines of
// `tentaflow_bus_topic_count` (one per running instance, `{#BUS_INSTANCE}`
// from the label) and declares every `tentaflow_bus_*` metric as an item
// prototype `name[{#BUS_INSTANCE}]` whose `PROMETHEUS_PATTERN` reads only the
// line of its instance (`name{bus_instance="{#BUS_INSTANCE}"}`). The
// `tentaflow_s3_*` metrics carry `s3_instance` and are discovered the same way.

use crate::metrics::traffic::TrafficKind;
use hyper::StatusCode;
use subtle::ConstantTimeEq;
use tracing::warn;

use crate::api::rate_limit::{rate_limiter, RateLimitResult};
use crate::bus::instance::BusInstanceId;
use crate::crypto::SettingsCipher;
use crate::db::{self, DbPool};
use crate::mesh::node_info_collector;
use crate::mesh::peer_store::MeshPeerStore;
use crate::metrics::RouterMetrics;
use crate::paths;
use crate::services::storage_admin;
use crate::services_repo::services::{list_all, ServiceStatus};

/// Embedded Zabbix template - one HTTP-agent master item polling
/// `/v1/metrics/zabbix`, plus a dependent item per metric key below
/// (Prometheus-pattern preprocessing). Exported at `<version>6.0</version>`
/// (plain top-level `<groups>`, not the `<template_groups>` split that only
/// exists from Zabbix 6.2 onward - 6.0 is importable into 6.0-7.x, the
/// reverse is not true). Served verbatim at `GET /v1/metrics/zabbix/template`.
const ZABBIX_TEMPLATE_XML: &[u8] = include_bytes!("../../../assets/zabbix-template.xml");

/// Snapshot of this node's operational metrics, ready for [`format_zabbix`].
/// Field grouping mirrors the sources named in `ZADANIA.md` Z5.
#[derive(Debug)]
pub struct ExportedMetrics {
    pub cpu_usage_percent: f32,
    pub cpu_temperature_c: Option<f32>,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub swap_used_mb: u64,
    pub swap_total_mb: u64,
    pub gpu_count: u64,
    pub gpu_usage_percent_avg: f32,
    pub gpu_vram_used_mb: u64,
    pub gpu_vram_total_mb: u64,
    pub router_requests_total: u64,
    pub router_errors_total: u64,
    pub router_requests_active: u64,
    pub router_tokens_per_second: u64,
    pub router_input_tokens_per_second: u64,
    pub services_total: u64,
    pub services_running: u64,
    pub services_degraded: u64,
    pub services_failed: u64,
    pub services_stopped: u64,
    pub flow_executions_total: u64,
    pub flow_executions_running: u64,
    pub flow_executions_completed: u64,
    pub flow_executions_error: u64,
    pub flow_executions_cancelled: u64,
    pub mesh_peers_known: u64,
    pub mesh_peers_connected: u64,
    pub fs_total_bytes: u64,
    pub fs_available_bytes: u64,
    pub fs_used_percent: f32,
    pub system_uptime_seconds: u64,
    // ---- TB-03 SLA, aggregated over every governed flow of this node (no
    // labels, like the metrics above). The totals count since the node started:
    // the gates' counters live in memory.
    /// Breaches open on this node, of every organization.
    pub sla_breaches_open: u64,
    /// Calls refused by a call limit or a full concurrency queue.
    pub sla_rejected_total: u64,
    /// Calls that hit their execution timeout.
    pub sla_timeouts_total: u64,
    /// Calls in flight on governed flows right now.
    pub sla_inflight: u64,
    // ---- Addon host-call audit (`events::addon_audit_outbox`).
    /// Audit rows recorded but not yet in `audit_log`. A value that keeps
    /// growing means delivery is failing.
    pub addon_audit_outbox_backlog: u64,
    /// Audit rows the process could not record since it started - every one
    /// is a gap in the audit trail.
    pub addon_audit_lost_total: u64,
    /// Addon UI handler runs (actions, panel opens) that took longer than the
    /// 2 s budget. The addon and action of each run are in the warn log.
    pub addon_ui_action_over_budget_total: u64,
    pub addon_clock_rollback_total: u64,
    /// UI connections closed because host answers outgrew the outbox
    /// reserve (close 4008).
    pub addon_ui_outbox_reserve_exhausted_total: u64,
    /// UI connections closed because more host answers had to survive a
    /// reset than the outbox retains (close 4010).
    pub addon_ui_retained_overflow_total: u64,
    /// Collab connections closed because their owed control frames
    /// exceeded the ledger (close 4009).
    pub collab_control_overflow_total: u64,
    // ---- Traffic statistics (TB-05), of this node, last five minutes.
    /// p95 of the time of a flow run, in microseconds; 0 when none ran.
    pub flow_latency_p95_us: u64,
    /// How many times a group of statistics keys began to spill into `__other`.
    pub traffic_stats_overflowed_total: u64,
    /// Deleted organizations and topics whose data the last attempt left on
    /// this node.
    pub erasures_failing: u64,
    /// Databases with rows of a deleted organization that wait for the word of
    /// their administrator.
    pub erasure_databases_waiting: u64,
    // ---- TentaBus M2 (PLAN §8.4), multi-instance (plan-app-platform §3.7)
    // - see `collect_bus_metrics`'s doc for how each entry is sourced, what
    // "best-effort" means for it, and why this is a `Vec` (one rollup per
    // RUNNING instance) rather than 16 flat scalar fields. `pub(crate)`,
    // not `pub` like every other field here: it carries `BusMetricsRollup`,
    // itself deliberately `pub(crate)` (it isn't a stabilized public type
    // yet). Nothing outside this crate constructs or reads
    // `ExportedMetrics` today (`format_zabbix`/`handle_request` are its only
    // consumers), so this is a compile-time-checked "not part of any public
    // API surface" note, not a behavior change.
    pub(crate) bus_instances: Vec<(BusInstanceId, BusMetricsRollup)>,
    /// "Magazyn danych": one rollup per S3 instance RUNNING on this node,
    /// labeled `s3_instance="<id>"` like the bus samples (`collect_s3_metrics`).
    pub(crate) s3_instances: Vec<(String, S3MetricsRollup)>,
}

/// The `tentaflow_s3_*` counters of one running S3 instance, since it started
/// on this node (in memory, like the SLA counters).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct S3MetricsRollup {
    pub requests_total: u64,
    pub errors_4xx_total: u64,
    pub errors_5xx_total: u64,
    pub denied_total: u64,
    pub bytes_in_total: u64,
    pub bytes_out_total: u64,
    pub request_duration_us_total: u64,
    pub access_log_pending: u64,
    pub access_log_refused_total: u64,
    pub access_log_written_total: u64,
    pub access_log_write_errors_total: u64,
    pub quota_alerts_total: u64,
}

impl S3MetricsRollup {
    /// The exported samples in their fixed order; the names are a contract
    /// with `assets/zabbix-template.xml`.
    fn values(&self) -> [(&'static str, u64); 12] {
        [
            ("tentaflow_s3_requests_total", self.requests_total),
            ("tentaflow_s3_errors_4xx_total", self.errors_4xx_total),
            ("tentaflow_s3_errors_5xx_total", self.errors_5xx_total),
            ("tentaflow_s3_denied_total", self.denied_total),
            ("tentaflow_s3_bytes_in_total", self.bytes_in_total),
            ("tentaflow_s3_bytes_out_total", self.bytes_out_total),
            (
                "tentaflow_s3_request_duration_us_total",
                self.request_duration_us_total,
            ),
            ("tentaflow_s3_access_log_pending", self.access_log_pending),
            (
                "tentaflow_s3_access_log_refused_total",
                self.access_log_refused_total,
            ),
            (
                "tentaflow_s3_access_log_written_total",
                self.access_log_written_total,
            ),
            (
                "tentaflow_s3_access_log_write_errors_total",
                self.access_log_write_errors_total,
            ),
            ("tentaflow_s3_quota_alerts_total", self.quota_alerts_total),
        ]
    }
}

/// Counters of every S3 instance running on this node.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn collect_s3_metrics() -> Vec<(String, S3MetricsRollup)> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut out: Vec<(String, S3MetricsRollup)> = crate::s3::all_running()
        .into_iter()
        .map(|(id, run)| {
            let m = &run.platform.metrics;
            let l = &run.log.counters;
            (
                id,
                S3MetricsRollup {
                    requests_total: m.requests.load(Relaxed),
                    errors_4xx_total: m.errors_4xx.load(Relaxed),
                    errors_5xx_total: m.errors_5xx.load(Relaxed),
                    denied_total: m.denied.load(Relaxed),
                    bytes_in_total: m.bytes_in.load(Relaxed),
                    bytes_out_total: m.bytes_out.load(Relaxed),
                    request_duration_us_total: m.duration_us.load(Relaxed),
                    access_log_pending: l.pending.load(Relaxed) as u64,
                    access_log_refused_total: l.refused.load(Relaxed),
                    access_log_written_total: l.written.load(Relaxed),
                    access_log_write_errors_total: l.write_errors.load(Relaxed),
                    quota_alerts_total: m.quota_alerts.load(Relaxed),
                },
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn collect_s3_metrics() -> Vec<(String, S3MetricsRollup)> {
    Vec::new()
}

/// Aggregates the snapshot from live in-process state (`router_metrics`,
/// `mesh_peer_store`) and SQLite (`db`). Best-effort: a source that fails to
/// read (e.g. a lock timeout) contributes zeros rather than failing the whole
/// scrape - a Zabbix poller times out on a missing endpoint far worse than it
/// handles a temporarily-zeroed counter. `local_node_id` excludes THIS node's
/// own row (seeded into `mesh_peer_store` by `seed_local`) from the peer
/// counts (P2.1) - those describe visibility of OTHER nodes.
pub fn collect(
    db: &DbPool,
    router_metrics: &RouterMetrics,
    mesh_peer_store: &MeshPeerStore,
    local_node_id: &str,
) -> ExportedMetrics {
    let fast = node_info_collector::collect_fast_metrics();
    let mem_total_mb = node_info_collector::total_memory_mb();

    let gpu_count = fast.gpus.len() as u64;
    let gpu_usage_percent_avg = if fast.gpus.is_empty() {
        0.0
    } else {
        fast.gpus.iter().map(|g| g.usage_percent).sum::<f32>() / fast.gpus.len() as f32
    };
    let gpu_vram_used_mb = fast.gpus.iter().map(|g| g.vram_used_mb).sum();
    let gpu_vram_total_mb = fast.gpus.iter().map(|g| g.vram_total_mb).sum();

    let router = router_metrics.snapshot();

    let services = service_counts(db);
    let flows = flow_execution_counts(db);

    let others = mesh_peer_store
        .list()
        .into_iter()
        .filter(|p| p.node_id != local_node_id)
        .count();
    let mesh_peers_connected = mesh_peer_store
        .list()
        .into_iter()
        .filter(|p| p.node_id != local_node_id && p.quic_connected)
        .count() as u64;
    let mesh_peers_known = others as u64;

    let (fs_total_bytes, fs_available_bytes) =
        storage_admin::disk_space(paths::tentaflow_home()).unwrap_or((0, 0));
    let fs_used_percent = if fs_total_bytes == 0 {
        0.0
    } else {
        let used = fs_total_bytes.saturating_sub(fs_available_bytes);
        (used as f64 / fs_total_bytes as f64 * 100.0) as f32
    };

    let bus_instances = collect_bus_metrics(db);
    let sla = collect_sla_metrics(db);
    let erasures = crate::services::org::erasure::alarms(db).unwrap_or_default();
    // Best-effort like every source here: an event log that is not open yet
    // reports an empty backlog rather than failing the scrape.
    let addon_audit_outbox_backlog = crate::events::db::pool()
        .and_then(|pool| crate::events::addon_audit_outbox::backlog(&pool))
        .map_or(0, |n| n.max(0) as u64);

    ExportedMetrics {
        cpu_usage_percent: fast.cpu_usage_percent,
        cpu_temperature_c: fast.cpu_temperature_c,
        mem_used_mb: fast.ram_used_mb,
        mem_total_mb,
        swap_used_mb: fast.swap_used_mb,
        swap_total_mb: fast.swap_total_mb,
        gpu_count,
        gpu_usage_percent_avg,
        gpu_vram_used_mb,
        gpu_vram_total_mb,
        router_requests_total: router.total_requests,
        router_errors_total: router.total_errors,
        router_requests_active: router.active_requests,
        router_tokens_per_second: router.tokens_per_second,
        router_input_tokens_per_second: router.input_tokens_per_second,
        services_total: services.0,
        services_running: services.1,
        services_degraded: services.2,
        services_failed: services.3,
        services_stopped: services.4,
        flow_executions_total: flows.0,
        flow_executions_running: flows.1,
        flow_executions_completed: flows.2,
        flow_executions_error: flows.3,
        flow_executions_cancelled: flows.4,
        mesh_peers_known,
        mesh_peers_connected,
        fs_total_bytes,
        fs_available_bytes,
        fs_used_percent,
        system_uptime_seconds: sysinfo::System::uptime(),
        sla_breaches_open: sla.breaches_open,
        sla_rejected_total: sla.rejected_total,
        sla_timeouts_total: sla.timeouts_total,
        sla_inflight: sla.inflight,
        addon_audit_outbox_backlog,
        addon_audit_lost_total: crate::events::addon_audit_outbox::lost_total(),
        addon_clock_rollback_total: crate::addon::server_call::clock_rollback_total(),
        addon_ui_action_over_budget_total: crate::dispatch::ui_lanes::over_budget_total(),
        addon_ui_outbox_reserve_exhausted_total: crate::addon::ui_session::reserve_exhausted_total(),
        addon_ui_retained_overflow_total: crate::addon::ui_session::retained_overflow_total(),
        collab_control_overflow_total: crate::collab::handles::control_overflow_total(),
        flow_latency_p95_us: crate::metrics::traffic::service::recent_p95_us(
            &[TrafficKind::Flow],
            None,
        ),
        traffic_stats_overflowed_total: crate::metrics::traffic::recorder().overflowed_total(),
        erasures_failing: erasures.failing,
        erasure_databases_waiting: erasures.waiting_for_confirmation,
        bus_instances,
        s3_instances: collect_s3_metrics(),
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SlaRollup {
    breaches_open: u64,
    rejected_total: u64,
    timeouts_total: u64,
    inflight: u64,
}

/// Sums the gates and counts the open breaches. Best-effort like the rest of
/// the snapshot: an unreadable breach table reads as none open. The totals are
/// counters in memory: they restart with the node, and a service that loses its
/// policy loses its gate once idle and its share of the sum, so the sum can
/// step down. The items of the shipped template store the raw value without a
/// delta step, so a graph shows such a step as a drop, not as a counter reset.
fn collect_sla_metrics(db: &DbPool) -> SlaRollup {
    let mut rollup = sum_gates(&crate::sla::global().gates());
    rollup.breaches_open = crate::sla::breach::count_open(db).unwrap_or(0);
    rollup
}

/// The gate-derived part of the rollup. `inflight` counts calls that are
/// running, not slots a bus reactor holds in reserve.
fn sum_gates(gates: &[(String, std::sync::Arc<crate::sla::ServiceGate>)]) -> SlaRollup {
    gates
        .iter()
        .fold(SlaRollup::default(), |mut acc, (_, gate)| {
            let stats = gate.stats();
            acc.rejected_total += stats.rejected_calls + stats.rejected_concurrency;
            acc.timeouts_total += stats.timeouts;
            acc.inflight += stats.running;
            acc
        })
}

/// Intermediate result of `collect_bus_metrics`, before being flattened into
/// [`ExportedMetrics`]'s `bus_*` fields.
#[derive(Debug, Default)]
pub(crate) struct BusMetricsRollup {
    publish_msgs_total: u64,
    publish_bytes_total: u64,
    consume_msgs_total: u64,
    throttled_total: u64,
    fsync_p99_us: u64,
    append_p99_us: u64,
    consumer_lag_max: u64,
    consumer_lag_sum: u64,
    dlq_depth: u64,
    topic_count: u64,
    partition_count: u64,
    disk_bytes: u64,
    isr_size_min: u64,
    isr_shrink_total: u64,
    leader_epoch_max: u64,
    replication_lag_bytes_max: u64,
    /// The 14 `tentaflow_bus_bridge*` aggregates of this instance (PLAN-M5-
    /// MOSTKI 5.5). NODE-LOCAL: they describe the bridge pumps THIS node runs.
    /// A node that is not the leader of the partitions an out route reads (or of
    /// partition 0 of an in route's topic) runs no pump for it: its counters for
    /// that route stand still, its lag is the backlog of its local group copy,
    /// and the bridge counts as `idle`, which is neither running nor failing.
    /// Counters are monotonic for the life of the process, also across a
    /// removed route or a deleted bridge (`bus::bridge::metrics`).
    bridges: crate::bus::bridge::metrics::BridgeMetrics,
    /// p95 of the time of a publish / of a consume or pull read this node
    /// counted for the instance in the last five minutes, in microseconds; 0
    /// when it timed none.
    publish_latency_p95_us: u64,
    consume_latency_p95_us: u64,
    /// R1: partitions this node leads that hold fewer copies than their topic
    /// is configured with (placed while nodes were out of reach).
    under_replicated_partitions: u64,
    /// B1/B2: `1` while this instance's replicated partitions are refused
    /// because its mesh is configured and its coordinator is not installed
    /// (the mesh or the replication start failed and is retried, or is still
    /// coming up), else `0`.
    replication_unavailable: u64,
}

/// TentaBus M2 (PLAN §8.4), multi-instance (plan-app-platform §3.7): one
/// `BusMetricsRollup` of the 16 `tentaflow_bus_*` metrics per entry of
/// `bus::running_instances()` - TentaBus is `singleton = false`, so a node
/// can run several fully isolated instances at once, and folding them into
/// one node-wide number would misattribute one instance's data to another
/// (or to whichever instance happened to be alone) exactly as `bus::
/// global()` used to. Zero running instances yields an empty `Vec` - never a
/// zero-valued rollup attributed to nothing, and never a panic (`running_
/// instances()` returning empty simply makes the iterator below yield
/// nothing).
///
/// Best-effort per instance, same convention as every other collector in
/// this file: nothing here can fail the whole scrape.
pub(crate) fn collect_bus_metrics(db: &DbPool) -> Vec<(BusInstanceId, BusMetricsRollup)> {
    crate::bus::running_instances()
        .into_iter()
        .map(|svc| {
            // `bus::running_instances()` only ever returns engines keyed by
            // an already-validated `BusInstanceId` (`BusService::new` takes
            // one, never a raw string, and re-derives `instance_id()` from
            // it) - same invariant `BusService::typed_instance_id` relies
            // on internally.
            let id = BusInstanceId::parse(svc.instance_id())
                .expect("running BusService instance ids are always valid BusInstanceIds");
            let rollup = collect_instance_bus_metrics(db, &svc);
            (id, rollup)
        })
        .collect()
}

/// Single-instance rollup for a caller that already holds the engine.
/// `collect_bus_metrics` (below) runs it once per running instance.
pub(crate) fn collect_instance_bus_metrics(
    db: &DbPool,
    svc: &crate::bus::BusService,
) -> BusMetricsRollup {
    let (publish_msgs_total, publish_bytes_total, consume_msgs_total, throttled_total) =
        svc.bus_metrics_snapshot();
    let (append_p99_us, fsync_p99_us) = crate::bus::BusService::bus_engine_p99_us();
    let (topic_count, partition_count) = bus_topic_and_partition_counts(db, svc.instance_id());
    let disk_bytes = dir_size_bytes(svc.bus_dir());

    let mut rollup = BusMetricsRollup {
        publish_msgs_total,
        publish_bytes_total,
        consume_msgs_total,
        throttled_total,
        append_p99_us,
        fsync_p99_us,
        topic_count,
        partition_count,
        disk_bytes,
        bridges: crate::bus::bridge::supervisor::bridge_metrics(svc.instance_id()),
        publish_latency_p95_us: crate::metrics::traffic::service::recent_p95_us(
            &[TrafficKind::Publish],
            Some(svc.instance_id()),
        ),
        consume_latency_p95_us: crate::metrics::traffic::service::recent_p95_us(
            &[TrafficKind::Consume, TrafficKind::Fetch],
            Some(svc.instance_id()),
        ),
        replication_unavailable: u64::from(svc.awaits_replication()),
        ..Default::default()
    };

    if let Some(coordinator) = svc.replication() {
        // No per-org scope to work from here (unlike every authenticated
        // `BusService` method, this collector has no `BusCallContext`), so
        // every org this node knows a bus topic for is rolled into one
        // node-wide figure - matching this whole endpoint's per-node (not
        // per-org) scope, same as `services_total`/`flow_executions_total`
        // above.
        let orgs = bus_org_ids(db, svc.instance_id());
        let mut isr_min: Option<u64> = None;
        let mut leader_epoch_max = 0u64;
        let mut lag_bytes_max = 0u64;
        let mut dlq_depth = 0u64;
        // High-watermarks collected alongside the rollup above so the
        // consumer-lag join below never has to re-derive which partitions
        // exist.
        let mut hw_by_org_topic = HighWatermarksByOrgTopic::new();

        let mut under_replicated = 0u64;
        let local_node_id = coordinator.local_node_id();
        for org in &orgs {
            let snapshot = coordinator.snapshot(org, None);
            let topics =
                crate::bus::topics::list_topics(db, svc.instance_id(), org).unwrap_or_default();
            if counts_unplaced(&snapshot.nodes, &local_node_id) {
                for cfg in &topics {
                    under_replicated += svc
                        .unplaced_partitions(org, cfg)
                        .map_or(0, |unplaced| unplaced.len() as u64);
                }
            }
            let configured: std::collections::HashMap<String, u32> = topics
                .into_iter()
                .map(|cfg| (cfg.name, cfg.replication_factor))
                .collect();
            for p in &snapshot.partitions {
                // Counted where the partition is led, so a sum across the
                // nodes counts it once.
                if led_here(p, &snapshot.nodes)
                    && configured
                        .get(&p.topic)
                        .is_some_and(|rf| p.replicas.len() < *rf as usize)
                {
                    under_replicated += 1;
                }
                let isr_len = p.isr.len() as u64;
                isr_min = Some(isr_min.map_or(isr_len, |m| m.min(isr_len)));
                leader_epoch_max = leader_epoch_max.max(p.leader_epoch as u64);
                if let Some(max_lag) = p.lagging.iter().map(|l| l.lag_bytes).max() {
                    lag_bytes_max = lag_bytes_max.max(max_lag);
                }
                if p.topic.starts_with(crate::bus::dlq::DLQ_TOPIC_PREFIX) {
                    dlq_depth += p.log_end_offset;
                }
                // Push, not insert-by-partition: `orgs` is a DISTINCT list
                // and the coordinator's registry is itself keyed by
                // (org, topic, partition), so one partition reaches this
                // point exactly once and no entry can shadow another.
                // Only what this node leads: a replica holds the group rows
                // too (`ReplOffsets::groups`), and counting a partition on
                // every node that copies it would multiply its lag in any
                // sum across nodes.
                if led_here(p, &snapshot.nodes) {
                    hw_by_org_topic
                        .entry(org.clone())
                        .or_default()
                        .entry(p.topic.clone())
                        .or_default()
                        .push((p.partition, p.high_watermark));
                }
            }
        }

        rollup.under_replicated_partitions = under_replicated;
        rollup.isr_size_min = isr_min.unwrap_or(0);
        rollup.isr_shrink_total = coordinator.isr_shrink_total();
        rollup.leader_epoch_max = leader_epoch_max;
        rollup.replication_lag_bytes_max = lag_bytes_max;
        rollup.dlq_depth = dlq_depth;

        let (consumer_lag_max, consumer_lag_sum) = accumulate_consumer_lag(
            &hw_by_org_topic,
            &bus_group_subscriptions(svc.local_db()),
            |org, group, topic, partition| {
                svc.group_committed_offset(org, group, topic, partition)
                    .ok()
            },
        );
        rollup.consumer_lag_max = consumer_lag_max;
        rollup.consumer_lag_sum = consumer_lag_sum;
    }
    // No coordinator installed: every replication-derived field above stays
    // at `BusMetricsRollup::default()`'s `0` - including `isr_shrink_total`,
    // which is a true reading here (no coordinator means nothing has ever
    // shrunk an ISR on this node), not a placeholder.

    rollup
}

/// This node leads `partition` of a replication snapshot.
fn led_here(
    partition: &crate::bus::PartitionReplicaInfo,
    nodes: &[crate::bus::ReplicaNodeInfo],
) -> bool {
    partition
        .leader_node_id
        .as_deref()
        .is_some_and(|leader| nodes.iter().any(|n| n.is_local && n.node_id == leader))
}

/// Whether this node counts the partitions with no assignment row, which no
/// node leads: the reachable node with the lowest id does, so a sum across
/// the nodes counts each once. A node that sees no other counts them.
fn counts_unplaced(nodes: &[crate::bus::ReplicaNodeInfo], local_node_id: &str) -> bool {
    nodes
        .iter()
        .filter(|n| n.reachable || n.node_id == local_node_id)
        .map(|n| n.node_id.as_str())
        .chain(std::iter::once(local_node_id))
        .min()
        == Some(local_node_id)
}

/// `org -> topic -> [(partition, high_watermark)]`. Nested by exactly the
/// two fields `accumulate_consumer_lag` joins on, so that join is a keyed
/// lookup: a flat `(org, topic, partition)` map has the partition - which
/// the subscription side does not know - in the key, and forced a walk of
/// every partition on the node per subscription.
type HighWatermarksByOrgTopic =
    std::collections::HashMap<String, std::collections::HashMap<String, Vec<(u32, u64)>>>;

/// Consumer lag: joins every registered `(org, group, topic)` subscription
/// (`bus_groups`) against the high-watermarks `collect_instance_bus_metrics`
/// collected from the replication snapshot, one `committed_offset` lookup
/// per partition the topic's own snapshot rows describe. Fjall's
/// `GroupOffsetStore` has no enumeration API (only point lookups keyed by
/// (org, group, topic, partition)), so a group with no `bus_groups` row
/// (never opened a consumer here) is correctly invisible to this join -
/// this reports lag only for currently-registered subscriptions, not a full
/// historical scan. `committed_offset` returning `None` (the store could not
/// answer) skips that partition rather than reporting it as zero-committed,
/// which would publish the whole log as lag.
///
/// Returns `(consumer_lag_max, consumer_lag_sum)`. Runs on the metrics
/// timer, hence the keyed lookup: it is O(subscriptions + joined
/// partitions), not O(subscriptions x partitions on the node).
fn accumulate_consumer_lag(
    hw_by_org_topic: &HighWatermarksByOrgTopic,
    subscriptions: &[(String, String, String)],
    committed_offset: impl Fn(&str, &str, &str, u32) -> Option<u64>,
) -> (u64, u64) {
    let mut lag_max = 0u64;
    let mut lag_sum = 0u64;
    for (org, group, topic) in subscriptions {
        let Some(partitions) = hw_by_org_topic.get(org).and_then(|t| t.get(topic)) else {
            continue;
        };
        for (partition, hw) in partitions {
            let Some(committed) = committed_offset(org, group, topic, *partition) else {
                continue;
            };
            let lag = hw.saturating_sub(committed);
            lag_max = lag_max.max(lag);
            lag_sum += lag;
        }
    }
    (lag_max, lag_sum)
}

/// Distinct org ids that have at least one row in `bus_topics` FOR THIS
/// INSTANCE (plan-app-platform §7 W4: `bus_topics` is keyed by `instance_id`
/// now) - this collector has no per-request org scope of its own, so every
/// replication-derived bus metric aggregates across every org THIS
/// INSTANCE knows about (see `collect_bus_metrics`'s doc).
fn bus_org_ids(db: &DbPool, instance_id: &str) -> Vec<String> {
    crate::db::repository::bus_topic_org_ids(db, instance_id).unwrap_or_default()
}

/// Every registered consumer-group subscription - `(org_id, group_id,
/// topic)` rows from `bus_groups` - feeding the consumer-lag join in
/// `collect_bus_metrics`. `db` here is the CALLER's `BusService::local_db()`
/// (plan-app-platform §7 W4: `bus_groups` lives in the per-instance content
/// database now, not the main pool), so no `instance_id` filter is needed -
/// the pool itself already is that one instance's own table.
fn bus_group_subscriptions(db: &DbPool) -> Vec<(String, String, String)> {
    crate::db::repository::bus_group_list_all(db)
        .map(|rows| {
            rows.into_iter()
                .map(|g| (g.org_id, g.group_id, g.topic))
                .collect()
        })
        .unwrap_or_default()
}

/// `(topic_count, partition_count)`, scoped to `instance_id` (plan-app-
/// platform §7 W4: `bus_topics` is keyed by `instance_id` now). `topic_count`
/// excludes internal `__dlq.*` topics (`bus::dlq::DLQ_TOPIC_PREFIX`) - an
/// operator's alerting on "how many topics exist" should not double-count
/// the DLQ TentaBus auto-creates per source topic. `partition_count` sums
/// every real topic's configured `partitions` column, DLQ topics included: a
/// DLQ topic's partitions are still real on-disk footprint this node
/// carries.
fn bus_topic_and_partition_counts(db: &DbPool, instance_id: &str) -> (u64, u64) {
    let Ok(conn) = db.read() else {
        return (0, 0);
    };
    let topic_count = conn
        .query_row(
            "SELECT COUNT(*) FROM bus_topics WHERE instance_id = ?1 AND name NOT LIKE '__dlq.%'",
            [instance_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as u64)
        .unwrap_or(0);
    let partition_count = conn
        .query_row(
            "SELECT COALESCE(SUM(partitions), 0) FROM bus_topics WHERE instance_id = ?1",
            [instance_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as u64)
        .unwrap_or(0);
    (topic_count, partition_count)
}

/// Best-effort recursive size (bytes) of every regular file under `dir` -
/// backs `tentaflow_bus_disk_bytes`. Plain `std::fs`, deliberately not a new
/// bus-engine API (PLAN §8.4): this is a metrics-only figure, not something
/// the engine itself needs to expose. Any error at any level (missing dir,
/// permissions, a file racing a concurrent delete) collapses that entry to
/// `0` rather than failing the whole scrape, matching every other collector
/// in this file. Depth-bounded purely as a defense against a symlink cycle,
/// not because the bus directory layout nests anywhere near this deep.
fn dir_size_bytes(dir: &std::path::Path) -> u64 {
    fn walk(dir: &std::path::Path, depth: u32) -> u64 {
        if depth > 64 {
            return 0;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in entries.filter_map(std::result::Result::ok) {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                total += walk(&entry.path(), depth + 1);
            } else if file_type.is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        total
    }
    walk(dir, 0)
}

/// (total, running, degraded, failed, stopped). `deploying`/`starting`/
/// `interrupted` are transient states folded into `total` only, to keep the
/// exported key set to the steady-state statuses an operator alerts on.
fn service_counts(db: &DbPool) -> (u64, u64, u64, u64, u64) {
    let Ok(conn) = db.read() else {
        return (0, 0, 0, 0, 0);
    };
    let Ok(rows) = list_all(&conn) else {
        return (0, 0, 0, 0, 0);
    };
    let total = rows.len() as u64;
    let mut running = 0u64;
    let mut degraded = 0u64;
    let mut failed = 0u64;
    let mut stopped = 0u64;
    for row in &rows {
        match row.status {
            ServiceStatus::Running => running += 1,
            ServiceStatus::Degraded => degraded += 1,
            ServiceStatus::Failed => failed += 1,
            ServiceStatus::Stopped => stopped += 1,
            ServiceStatus::Deploying | ServiceStatus::Starting | ServiceStatus::Interrupted => {}
        }
    }
    (total, running, degraded, failed, stopped)
}

/// (total, running, completed, error, cancelled) - status values written by
/// `flow_engine::executor::persist_execution` / `create_execution_record`.
fn flow_execution_counts(db: &DbPool) -> (u64, u64, u64, u64, u64) {
    let Ok(conn) = db.read() else {
        return (0, 0, 0, 0, 0);
    };
    let Ok(mut stmt) = conn.prepare("SELECT status, COUNT(*) FROM flow_executions GROUP BY status")
    else {
        return (0, 0, 0, 0, 0);
    };
    let Ok(mapped) = stmt.query_map([], |row| {
        let status: String = row.get(0)?;
        let count: i64 = row.get(1)?;
        Ok((status, count))
    }) else {
        return (0, 0, 0, 0, 0);
    };
    let rows: Vec<(String, i64)> = mapped.filter_map(std::result::Result::ok).collect();

    let mut total = 0u64;
    let mut running = 0u64;
    let mut completed = 0u64;
    let mut error = 0u64;
    let mut cancelled = 0u64;
    for (status, count) in rows {
        let count = count.max(0) as u64;
        total += count;
        match status.as_str() {
            "running" => running += count,
            "completed" => completed += count,
            "error" => error += count,
            "cancelled" => cancelled += count,
            _ => {}
        }
    }
    (total, running, completed, error, cancelled)
}

/// Pushes an integer-valued line unconditionally (no NaN/Inf concept for
/// integers). `key` takes `impl Into<String>` rather than `&'static str`
/// (pre-multi-instance-bus shape) because a labeled `tentaflow_bus_*` key
/// (`push_bus_metric`, below) is built at runtime from an instance id, not a
/// static string.
fn push_int(lines: &mut Vec<(String, String)>, key: impl Into<String>, value: u64) {
    lines.push((key.into(), value.to_string()));
}

/// Pushes a float-valued line, but only when `value` is finite (P3.3) - a
/// NaN or +/-inf reading (e.g. a `0/0` percentage on a since-fixed source)
/// must not reach Zabbix as a bogus number a trigger could act on; skipping
/// the line is indistinguishable from "not collected", which is the correct,
/// safe reading for a scrape that could not produce a real value.
fn push_float(lines: &mut Vec<(String, String)>, key: impl Into<String>, value: f32) {
    if value.is_finite() {
        lines.push((key.into(), format!("{value:.2}")));
    }
}

/// Samples one running bus instance adds: the 16 engine metrics, the 2 latency
/// figures and the 14 bridge aggregates.
const BUS_METRICS_PER_INSTANCE: usize = 32;

/// Pushes one `tentaflow_bus_*` sample labeled `bus_instance="<id>"` (plan-
/// app-platform §3.7) - `bus_instance`, never `instance`: Prometheus scrape
/// configs reserve the `instance` label name for their own target
/// relabeling, and a metric that ships its own `instance` label collides
/// with it. One call per (instance, metric) pair in `format_zabbix`'s bus
/// loop below.
fn push_bus_metric(
    lines: &mut Vec<(String, String)>,
    name: &str,
    instance: &BusInstanceId,
    value: u64,
) {
    push_int(
        lines,
        format!("{name}{{bus_instance=\"{instance}\"}}"),
        value,
    );
}

/// The 14 bridge metrics of an instance, in the fixed order they are exported.
/// The names are a contract with `assets/zabbix-template.xml`
/// (`bridge_metric_names_are_pinned` pins them in the tests).
fn bridge_metric_values(
    b: &crate::bus::bridge::metrics::BridgeMetrics,
) -> [(&'static str, u64); 14] {
    [
        ("tentaflow_bus_bridges_configured", b.bridges_configured),
        ("tentaflow_bus_bridges_running", b.bridges_running),
        ("tentaflow_bus_bridges_failing", b.bridges_failing),
        (
            "tentaflow_bus_bridge_out_msgs_total",
            b.bridge_out_msgs_total,
        ),
        ("tentaflow_bus_bridge_in_msgs_total", b.bridge_in_msgs_total),
        (
            "tentaflow_bus_bridge_out_bytes_total",
            b.bridge_out_bytes_total,
        ),
        (
            "tentaflow_bus_bridge_in_bytes_total",
            b.bridge_in_bytes_total,
        ),
        (
            "tentaflow_bus_bridge_delivery_errors_total",
            b.bridge_delivery_errors_total,
        ),
        (
            "tentaflow_bus_bridge_reconnects_total",
            b.bridge_reconnects_total,
        ),
        ("tentaflow_bus_bridge_dlq_total", b.bridge_dlq_total),
        (
            "tentaflow_bus_bridge_loop_dropped_total",
            b.bridge_loop_dropped_total,
        ),
        ("tentaflow_bus_bridge_out_lag_max", b.bridge_out_lag_max),
        (
            "tentaflow_bus_bridge_out_lag_seconds_max",
            b.bridge_out_lag_seconds_max,
        ),
        (
            "tentaflow_bus_bridge_in_inflight_bytes",
            b.bridge_in_inflight_bytes,
        ),
    ]
}

/// Renders a snapshot as Zabbix HTTP-agent / Prometheus-exposition lines:
/// `key value\n`, one metric per line, `tentaflow_*` (underscored - see the
/// module header on why dots would be wrong here). Key order is fixed
/// (matches the field order in [`ExportedMetrics`] /
/// `assets/zabbix-template.xml`) so a diff between two scrapes is stable;
/// `tentaflow_cpu_temperature_c` is omitted entirely when the platform
/// exposes no CPU temperature sensor (or a non-finite reading) rather than
/// emitting a sentinel value a trigger could mistake for a real reading.
/// `tentaflow_bus_*` is the one label-bearing exception - see the module
/// header's multi-instance note and `push_bus_metric`.
pub fn format_zabbix(m: &ExportedMetrics) -> String {
    let mut lines: Vec<(String, String)> =
        Vec::with_capacity(35 + m.bus_instances.len() * BUS_METRICS_PER_INSTANCE);
    push_float(
        &mut lines,
        "tentaflow_cpu_usage_percent",
        m.cpu_usage_percent,
    );
    if let Some(temp) = m.cpu_temperature_c {
        push_float(&mut lines, "tentaflow_cpu_temperature_c", temp);
    }
    push_int(&mut lines, "tentaflow_mem_used_mb", m.mem_used_mb);
    push_int(&mut lines, "tentaflow_mem_total_mb", m.mem_total_mb);
    push_int(&mut lines, "tentaflow_swap_used_mb", m.swap_used_mb);
    push_int(&mut lines, "tentaflow_swap_total_mb", m.swap_total_mb);
    push_int(&mut lines, "tentaflow_gpu_count", m.gpu_count);
    push_float(
        &mut lines,
        "tentaflow_gpu_usage_percent_avg",
        m.gpu_usage_percent_avg,
    );
    push_int(&mut lines, "tentaflow_gpu_vram_used_mb", m.gpu_vram_used_mb);
    push_int(
        &mut lines,
        "tentaflow_gpu_vram_total_mb",
        m.gpu_vram_total_mb,
    );
    push_int(
        &mut lines,
        "tentaflow_router_requests_total",
        m.router_requests_total,
    );
    push_int(
        &mut lines,
        "tentaflow_router_errors_total",
        m.router_errors_total,
    );
    push_int(
        &mut lines,
        "tentaflow_router_requests_active",
        m.router_requests_active,
    );
    push_int(
        &mut lines,
        "tentaflow_router_tokens_per_second",
        m.router_tokens_per_second,
    );
    push_int(
        &mut lines,
        "tentaflow_router_input_tokens_per_second",
        m.router_input_tokens_per_second,
    );
    push_int(&mut lines, "tentaflow_services_total", m.services_total);
    push_int(&mut lines, "tentaflow_services_running", m.services_running);
    push_int(
        &mut lines,
        "tentaflow_services_degraded",
        m.services_degraded,
    );
    push_int(&mut lines, "tentaflow_services_failed", m.services_failed);
    push_int(&mut lines, "tentaflow_services_stopped", m.services_stopped);
    push_int(
        &mut lines,
        "tentaflow_flows_executions_total",
        m.flow_executions_total,
    );
    push_int(
        &mut lines,
        "tentaflow_flows_executions_running",
        m.flow_executions_running,
    );
    push_int(
        &mut lines,
        "tentaflow_flows_executions_completed",
        m.flow_executions_completed,
    );
    push_int(
        &mut lines,
        "tentaflow_flows_executions_error",
        m.flow_executions_error,
    );
    push_int(
        &mut lines,
        "tentaflow_flows_executions_cancelled",
        m.flow_executions_cancelled,
    );
    push_int(&mut lines, "tentaflow_mesh_peers_known", m.mesh_peers_known);
    push_int(
        &mut lines,
        "tentaflow_mesh_peers_connected",
        m.mesh_peers_connected,
    );
    push_int(&mut lines, "tentaflow_fs_total_bytes", m.fs_total_bytes);
    push_int(
        &mut lines,
        "tentaflow_fs_available_bytes",
        m.fs_available_bytes,
    );
    push_float(&mut lines, "tentaflow_fs_used_percent", m.fs_used_percent);
    push_int(
        &mut lines,
        "tentaflow_system_uptime_seconds",
        m.system_uptime_seconds,
    );
    push_int(
        &mut lines,
        "tentaflow_sla_breaches_open",
        m.sla_breaches_open,
    );
    push_int(
        &mut lines,
        "tentaflow_sla_rejected_total",
        m.sla_rejected_total,
    );
    push_int(
        &mut lines,
        "tentaflow_sla_timeouts_total",
        m.sla_timeouts_total,
    );
    push_int(&mut lines, "tentaflow_sla_inflight", m.sla_inflight);
    push_int(
        &mut lines,
        "tentaflow_addon_audit_outbox_backlog",
        m.addon_audit_outbox_backlog,
    );
    push_int(
        &mut lines,
        "tentaflow_addon_audit_lost_total",
        m.addon_audit_lost_total,
    );
    push_int(
        &mut lines,
        "tentaflow_addon_clock_rollback_total",
        m.addon_clock_rollback_total,
    );
    push_int(
        &mut lines,
        "tentaflow_addon_ui_action_over_budget_total",
        m.addon_ui_action_over_budget_total,
    );
    push_int(
        &mut lines,
        "tentaflow_addon_ui_outbox_reserve_exhausted_total",
        m.addon_ui_outbox_reserve_exhausted_total,
    );
    push_int(
        &mut lines,
        "tentaflow_addon_ui_retained_overflow_total",
        m.addon_ui_retained_overflow_total,
    );
    push_int(
        &mut lines,
        "tentaflow_collab_control_overflow_total",
        m.collab_control_overflow_total,
    );
    push_int(
        &mut lines,
        "tentaflow_flow_latency_p95_us",
        m.flow_latency_p95_us,
    );
    push_int(
        &mut lines,
        "tentaflow_traffic_stats_overflowed_total",
        m.traffic_stats_overflowed_total,
    );
    push_int(&mut lines, "tentaflow_erasures_failing", m.erasures_failing);
    push_int(
        &mut lines,
        "tentaflow_erasure_databases_waiting",
        m.erasure_databases_waiting,
    );

    // ---- TentaBus M2 (PLAN §8.4), multi-instance (plan-app-platform §3.7):
    // counters, p99s, lag, dlq, counts, disk, isr, epoch, replication lag,
    // throttled - see `collect_bus_metrics`'s doc for how each is sourced.
    // One full set of 16 samples per RUNNING instance, each labeled
    // `bus_instance="<id>"` (`push_bus_metric`) - zero running instances
    // emits none of these lines at all.
    for (instance, rollup) in &m.bus_instances {
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_publish_msgs_total",
            instance,
            rollup.publish_msgs_total,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_publish_bytes_total",
            instance,
            rollup.publish_bytes_total,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_consume_msgs_total",
            instance,
            rollup.consume_msgs_total,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_fsync_p99_us",
            instance,
            rollup.fsync_p99_us,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_append_p99_us",
            instance,
            rollup.append_p99_us,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_consumer_lag_max",
            instance,
            rollup.consumer_lag_max,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_consumer_lag_sum",
            instance,
            rollup.consumer_lag_sum,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_dlq_depth",
            instance,
            rollup.dlq_depth,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_topic_count",
            instance,
            rollup.topic_count,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_partition_count",
            instance,
            rollup.partition_count,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_disk_bytes",
            instance,
            rollup.disk_bytes,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_isr_size_min",
            instance,
            rollup.isr_size_min,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_isr_shrink_total",
            instance,
            rollup.isr_shrink_total,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_leader_epoch_max",
            instance,
            rollup.leader_epoch_max,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_replication_lag_bytes_max",
            instance,
            rollup.replication_lag_bytes_max,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_throttled_total",
            instance,
            rollup.throttled_total,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_publish_latency_p95_us",
            instance,
            rollup.publish_latency_p95_us,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_consume_latency_p95_us",
            instance,
            rollup.consume_latency_p95_us,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_under_replicated_partitions",
            instance,
            rollup.under_replicated_partitions,
        );
        push_bus_metric(
            &mut lines,
            "tentaflow_bus_replication_unavailable",
            instance,
            rollup.replication_unavailable,
        );
        // Bridges (PLAN-M5-MOSTKI 5.5): per instance, never per bridge or route.
        for (name, value) in bridge_metric_values(&rollup.bridges) {
            push_bus_metric(&mut lines, name, instance, value);
        }
    }

    // "Magazyn danych": one set per S3 instance running on this node, labeled
    // `s3_instance` for the same reason the bus uses `bus_instance`.
    for (instance, rollup) in &m.s3_instances {
        for (name, value) in rollup.values() {
            push_int(
                &mut lines,
                format!("{name}{{s3_instance=\"{instance}\"}}"),
                value,
            );
        }
    }

    let mut out = String::new();
    for (key, value) in lines {
        out.push_str(&key);
        out.push(' ');
        out.push_str(&value);
        out.push('\n');
    }
    out
}

/// Constant-time token comparison - same pattern as
/// `services/signed_urls/issuer.rs` (`subtle::ConstantTimeEq`). An empty
/// `expected` never matches, even against an empty `provided` (P3.7): the
/// caller (`handle_request`) already refuses to treat an empty configured
/// token as "configured", but this guard keeps the primitive itself safe
/// regardless of caller discipline. A length mismatch still short-circuits
/// (as `issuer.rs` does too): hiding that leak would require padding both
/// sides to a fixed size, which the token's length never needs to be secret
/// for.
fn token_matches(provided: &str, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    let provided = provided.as_bytes();
    let expected = expected.as_bytes();
    provided.len() == expected.len() && bool::from(provided.ct_eq(expected))
}

/// HTTP-agnostic result of a Zabbix route. The caller in
/// `api/unified_server.rs` wraps this into a `hyper::Response`.
pub struct ZabbixResponse {
    pub status: StatusCode,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    /// `Some("no-store")` for the metrics route (P3.10) - never cache a live
    /// scrape. `None` for the template (a static asset; letting normal HTTP
    /// caching apply is fine and is what makes a plain `<a href download>`
    /// pleasant to use).
    pub cache_control: Option<&'static str>,
    /// Seconds the caller should wait before retrying - set on 429 only.
    pub retry_after_secs: Option<u64>,
}

impl ZabbixResponse {
    fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            content_type: "text/plain; charset=utf-8",
            body: Vec::new(),
            cache_control: None,
            retry_after_secs: None,
        }
    }

    fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            content_type: "text/plain; charset=utf-8",
            body: Vec::new(),
            cache_control: None,
            retry_after_secs: None,
        }
    }

    fn rate_limited(retry_after_secs: f64) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            content_type: "text/plain; charset=utf-8",
            body: Vec::new(),
            cache_control: None,
            retry_after_secs: Some(retry_after_secs.ceil().max(1.0) as u64),
        }
    }
}

fn setting_enabled(db: &DbPool, key: &str) -> bool {
    matches!(
        db::repository::get_setting(db, key)
            .ok()
            .flatten()
            .as_deref(),
        Some("1") | Some("true")
    )
}

/// Logs a rejected request without ever including the token value - callers
/// pass a short, fixed `reason` (never request-controlled data).
fn log_unauthorized(client_ip: &str, reason: &str) {
    warn!(
        target: "security",
        client_ip,
        reason,
        "zabbix metrics endpoint: request rejected"
    );
}

/// Handles both Zabbix routes (`/v1/metrics/zabbix` and
/// `/v1/metrics/zabbix/template`). `bearer_token` is the raw value after
/// `Bearer ` in the `Authorization` header, `client_ip` the caller's address
/// with any port stripped (both already extracted by the caller - this
/// function has no HTTP-parsing concerns, only the auth/rate-limit decision
/// and the response body). GET-only and blocking-IO-via-`spawn_blocking` are
/// also the caller's responsibility (`api/unified_server.rs`).
#[allow(clippy::too_many_arguments)] // each param is a distinct request-scoped input, not a group to bundle
pub fn handle_request(
    path: &str,
    bearer_token: Option<&str>,
    client_ip: &str,
    db: &DbPool,
    settings_cipher: &SettingsCipher,
    router_metrics: &RouterMetrics,
    mesh_peer_store: &MeshPeerStore,
    local_node_id: &str,
) -> ZabbixResponse {
    if !setting_enabled(db, "monitoring_zabbix_enabled") {
        // Fail-closed: the feature is off, so neither route exists.
        return ZabbixResponse::not_found();
    }

    if path == "/v1/metrics/zabbix/template" {
        return match rate_limiter().check(client_ip) {
            RateLimitResult::Allow => ZabbixResponse {
                status: StatusCode::OK,
                content_type: "application/xml",
                body: ZABBIX_TEMPLATE_XML.to_vec(),
                cache_control: None,
                retry_after_secs: None,
            },
            RateLimitResult::IpLimit {
                retry_after_secs, ..
            }
            | RateLimitResult::GlobalLimit { retry_after_secs } => {
                ZabbixResponse::rate_limited(retry_after_secs)
            }
        };
    }

    if path != "/v1/metrics/zabbix" {
        return ZabbixResponse::not_found();
    }

    match rate_limiter().check(client_ip) {
        RateLimitResult::Allow => {}
        RateLimitResult::IpLimit {
            retry_after_secs, ..
        }
        | RateLimitResult::GlobalLimit { retry_after_secs } => {
            return ZabbixResponse::rate_limited(retry_after_secs);
        }
    }

    // Distinguish "not configured" from "stored but undecryptable" (P2.5): the
    // latter is almost always a value left over from before `_token` keys
    // were auto-encrypted, and deserves an operator-visible hint distinct
    // from a plain 401 - without ever logging the value itself.
    let configured_token = match db::repository::get_setting_secure(
        db,
        "monitoring_zabbix_token",
        settings_cipher,
    ) {
        Ok(Some(t)) if !t.is_empty() => Some(t),
        Ok(_) => None,
        Err(_) => {
            warn!(
                target: "security",
                "monitoring_zabbix_token appears stored as plaintext - re-save via settings as secret"
            );
            None
        }
    };
    let Some(configured_token) = configured_token else {
        // Enabled but nothing to authenticate against - cannot ever grant access.
        log_unauthorized(client_ip, "token not configured");
        return ZabbixResponse::unauthorized();
    };
    let authorized = bearer_token.is_some_and(|t| token_matches(t, &configured_token));
    if !authorized {
        log_unauthorized(client_ip, "missing or invalid bearer token");
        return ZabbixResponse::unauthorized();
    }

    let snapshot = collect(db, router_metrics, mesh_peer_store, local_node_id);
    ZabbixResponse {
        status: StatusCode::OK,
        content_type: "text/plain; charset=utf-8",
        body: format_zabbix(&snapshot).into_bytes(),
        cache_control: Some("no-store"),
        retry_after_secs: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sample_bus_instance_id() -> BusInstanceId {
        BusInstanceId::parse("tentabus-1a2b3c4d").expect("valid test instance id")
    }

    /// Every metric key `format_zabbix` can emit has a matching Zabbix item
    /// `<key>` in the shipped template (P3.4) - this is exactly the class of
    /// bug that shipped once already (P1.1): a template whose preprocessing
    /// parameters silently matched nothing. A `tentaflow_bus_*` metric
    /// (`{bus_instance="..."}`, plan-app-platform §3.7; `{s3_instance="..."}`)
    /// is an item prototype of its instance discovery, never a plain item: a
    /// node without that instance has no such line and Zabbix would show the
    /// item as broken, and two instances would be two answers to one item.
    #[test]
    fn template_item_keys_match_format_zabbix_keys() {
        let all_present = ExportedMetrics {
            cpu_temperature_c: Some(48.3),
            ..zeroed_metrics()
        };
        let body = format_zabbix(&all_present);
        let emitted: std::collections::HashSet<&str> = body
            .lines()
            .map(|l| l.split(' ').next().unwrap().split('{').next().unwrap())
            .collect();

        let template = template_parts();
        assert!(
            template
                .items
                .iter()
                .all(|k| !k.starts_with("tentaflow_bus_") && !k.starts_with("tentaflow_s3_")),
            "a metric of an instance must be a prototype per instance"
        );
        // The master (raw scrape) item's own key is not an exported metric.
        let template_keys: std::collections::HashSet<&str> = template
            .items
            .iter()
            .map(String::as_str)
            .filter(|k| *k != "tentaflow_metrics_raw")
            .chain(template.discoveries.iter().flat_map(|rule| {
                rule.prototypes.iter().map(move |(key, _)| {
                    key.strip_suffix(&format!("[{}]", rule.lld_macro))
                        .expect("a prototype is keyed by its instance")
                })
            }))
            .collect();

        assert_eq!(
            emitted, template_keys,
            "format_zabbix keys and template dependent-item keys must match exactly"
        );
    }

    /// Round 3, blocker 2: a partition with no assignment row has no leader
    /// to count it, so the reachable node with the lowest id does, once,
    /// and a node that is out of reach does not hold the count back.
    #[test]
    fn the_lowest_reachable_node_counts_the_partitions_nobody_leads() {
        let node = |id: &str, reachable: bool| crate::bus::ReplicaNodeInfo {
            node_id: id.to_string(),
            label: id.to_string(),
            environment: tentaflow_protocol::environment::NodeEnvironment::Prod,
            is_local: false,
            reachable,
            last_heartbeat_ms_ago: None,
            leader_count: 0,
            follower_count: 0,
            isr_count: 0,
        };
        let nodes = [node("a", true), node("b", true), node("c", true)];
        let counting: Vec<&str> = ["a", "b", "c"]
            .into_iter()
            .filter(|local| counts_unplaced(&nodes, local))
            .collect();
        assert_eq!(counting, ["a"]);

        let a_down = [node("a", false), node("b", true), node("c", true)];
        assert!(counts_unplaced(&a_down, "b"));
        assert!(!counts_unplaced(&a_down, "c"));
        assert!(
            counts_unplaced(&[], "z"),
            "a node that sees no other counts them"
        );
    }

    /// One scraped line: the metric name, its labels, the value.
    fn sample(line: &str) -> (&str, std::collections::BTreeMap<&str, &str>, &str) {
        let (key, value) = line.rsplit_once(' ').expect("key value");
        let (name, labels) = key.split_once('{').unwrap_or((key, "}"));
        let labels = labels
            .strip_suffix('}')
            .expect("closed labels")
            .split(',')
            .filter(|l| !l.is_empty())
            .map(|l| {
                let (k, v) = l.split_once('=').expect("label=value");
                (k, v.trim_matches('"'))
            })
            .collect();
        (name, labels, value)
    }

    /// TB-05 S4-fix W9: two instances with different figures are two sets of
    /// items in Zabbix. The discovery finds both, and the item of each reads
    /// exactly its own line.
    #[test]
    fn every_instance_gets_its_own_items_from_the_template() {
        let second = BusInstanceId::parse("tentabus-5e6f7a8b").expect("valid test instance id");
        let bus = |publish_latency_p95_us| BusMetricsRollup {
            publish_latency_p95_us,
            ..BusMetricsRollup::default()
        };
        let s3 = |requests_total| S3MetricsRollup {
            requests_total,
            ..S3MetricsRollup::default()
        };
        let body = format_zabbix(&ExportedMetrics {
            bus_instances: vec![
                (sample_bus_instance_id(), bus(1_200)),
                (second.clone(), bus(3_400)),
            ],
            s3_instances: vec![
                ("s3-1a2b3c4d".to_string(), s3(12)),
                ("s3-5e6f7a8b".to_string(), s3(34)),
            ],
            ..zeroed_metrics()
        });
        let lines: Vec<_> = body.lines().map(sample).collect();
        let template = template_parts();
        assert_eq!(template.discoveries.len(), 2);

        let bus_ids = [sample_bus_instance_id().to_string(), second.to_string()];
        for (label, instances, metric, values) in [
            (
                "bus_instance",
                [bus_ids[0].as_str(), bus_ids[1].as_str()],
                "tentaflow_bus_publish_latency_p95_us",
                ["1200", "3400"],
            ),
            (
                "s3_instance",
                ["s3-1a2b3c4d", "s3-5e6f7a8b"],
                "tentaflow_s3_requests_total",
                ["12", "34"],
            ),
        ] {
            let rule = template
                .discoveries
                .iter()
                .find(|rule| rule.path == format!("$.labels.{label}"))
                .expect("a discovery of these instances");
            let mut discovered: Vec<&str> = lines
                .iter()
                .filter(|(name, ..)| *name == rule.pattern)
                .map(|(_, labels, _)| labels[label])
                .collect();
            discovered.sort_unstable();
            let mut running = instances;
            running.sort_unstable();
            assert_eq!(
                discovered, running,
                "one discovered instance per running one"
            );

            for (instance, value) in instances.iter().zip(values) {
                for (key, pattern) in &rule.prototypes {
                    let line = format!("{} 0", pattern.replace(&rule.lld_macro, instance));
                    let (name, wanted, _) = sample(&line);
                    let found: Vec<&str> = lines
                        .iter()
                        .filter(|(n, labels, _)| {
                            *n == name && wanted.iter().all(|(k, v)| labels.get(k) == Some(v))
                        })
                        .map(|(.., value)| *value)
                        .collect();
                    assert_eq!(found.len(), 1, "{key} of {instance}: {found:?}");
                    if name == metric {
                        assert_eq!(found[0], value, "{instance}");
                    }
                }
            }
        }
    }

    fn zeroed_metrics() -> ExportedMetrics {
        ExportedMetrics {
            cpu_usage_percent: 0.0,
            cpu_temperature_c: None,
            mem_used_mb: 0,
            mem_total_mb: 0,
            swap_used_mb: 0,
            swap_total_mb: 0,
            gpu_count: 0,
            gpu_usage_percent_avg: 0.0,
            gpu_vram_used_mb: 0,
            gpu_vram_total_mb: 0,
            router_requests_total: 0,
            router_errors_total: 0,
            router_requests_active: 0,
            router_tokens_per_second: 0,
            router_input_tokens_per_second: 0,
            services_total: 0,
            services_running: 0,
            services_degraded: 0,
            services_failed: 0,
            services_stopped: 0,
            flow_executions_total: 0,
            flow_executions_running: 0,
            flow_executions_completed: 0,
            flow_executions_error: 0,
            flow_executions_cancelled: 0,
            mesh_peers_known: 0,
            mesh_peers_connected: 0,
            fs_total_bytes: 0,
            fs_available_bytes: 0,
            fs_used_percent: 0.0,
            system_uptime_seconds: 0,
            sla_breaches_open: 0,
            sla_rejected_total: 0,
            sla_timeouts_total: 0,
            sla_inflight: 0,
            addon_audit_outbox_backlog: 0,
            addon_audit_lost_total: 0,
            addon_clock_rollback_total: 0,
            addon_ui_action_over_budget_total: 0,
            addon_ui_outbox_reserve_exhausted_total: 0,
            addon_ui_retained_overflow_total: 0,
            collab_control_overflow_total: 0,
            flow_latency_p95_us: 0,
            traffic_stats_overflowed_total: 0,
            erasures_failing: 0,
            erasure_databases_waiting: 0,
            // One all-zero-valued instance rather than an empty `Vec` - this
            // fixture's job (`template_item_keys_match_format_zabbix_keys`)
            // is to emit every `tentaflow_bus_*` metric NAME at least once so
            // the template-key comparison sees the full set; zero running
            // instances would instead emit none of them at all (see
            // `format_zabbix_omits_bus_metrics_when_no_instance_is_running`).
            bus_instances: vec![(sample_bus_instance_id(), BusMetricsRollup::default())],
            s3_instances: vec![("s3-00000000".to_string(), S3MetricsRollup::default())],
        }
    }

    /// What the template declares.
    #[derive(Default)]
    struct TemplateParts {
        /// `<key>` of every plain item (the master item included).
        items: std::collections::HashSet<String>,
        discoveries: Vec<Discovery>,
    }

    /// A discovery rule: how the instances are found and what each one gets.
    #[derive(Default)]
    struct Discovery {
        /// The `PROMETHEUS_TO_JSON` pattern.
        pattern: String,
        /// `{#..._INSTANCE}` and the LLD path of its value.
        lld_macro: String,
        path: String,
        /// `(key, PROMETHEUS_PATTERN)` of every item prototype.
        prototypes: Vec<(String, String)>,
    }

    fn template_parts() -> TemplateParts {
        use quick_xml::events::Event;
        use quick_xml::Reader;

        let xml = std::str::from_utf8(ZABBIX_TEMPLATE_XML).expect("template is utf8");
        let mut reader = Reader::from_str(xml);
        let mut buf = Vec::new();
        let mut path: Vec<String> = Vec::new();
        let mut parts = TemplateParts::default();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Eof) => break,
                Ok(Event::Start(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                    if name == "discovery_rule" {
                        parts.discoveries.push(Discovery::default());
                    } else if name == "item_prototype" {
                        let rule = parts.discoveries.last_mut().expect("in a discovery");
                        rule.prototypes.push((String::new(), String::new()));
                    }
                    path.push(name);
                }
                Ok(Event::End(_)) => {
                    path.pop();
                }
                Ok(Event::Text(t)) => {
                    let text = t.decode().expect("valid text").into_owned();
                    let at = path.join("/");
                    if at.ends_with("/item/key") {
                        parts.items.insert(text);
                        continue;
                    }
                    let Some(rule) = parts.discoveries.last_mut() else {
                        continue;
                    };
                    let prototype = rule.prototypes.last_mut();
                    if at.ends_with("/item_prototype/key") {
                        prototype.expect("in a prototype").0 = text;
                    } else if at
                        .ends_with("/item_prototype/preprocessing/step/parameters/parameter")
                    {
                        let prototype = prototype.expect("in a prototype");
                        if prototype.1.is_empty() {
                            prototype.1 = text;
                        }
                    } else if at
                        .ends_with("/discovery_rule/preprocessing/step/parameters/parameter")
                    {
                        rule.pattern = text;
                    } else if at.ends_with("/lld_macro_path/lld_macro") {
                        rule.lld_macro = text;
                    } else if at.ends_with("/lld_macro_path/path") {
                        rule.path = text;
                    }
                }
                Err(e) => panic!("template xml parse error: {e}"),
                _ => {}
            }
        }
        parts
    }

    /// The template declares the XML of Zabbix 6.0, so every constant in it
    /// is one that version's import takes (`C60XmlValidator` of Zabbix 6.0):
    /// an item type of 6.0 (`DEPENDENT`; the import refuses `DEPENDENT_ITEM`),
    /// a discovery rule type, a preprocessing step, a value type,
    /// `YES`/`NO` where no macro is taken, the uuids it wants and none it
    /// refuses; every dependent item and prototype names its master item; and
    /// every user macro the template uses is one it defines (an undefined one
    /// leaves a trigger that never fires).
    #[test]
    fn the_template_uses_only_constants_the_xml_of_zabbix_6_0_takes() {
        use quick_xml::events::Event;
        use quick_xml::Reader;

        const ITEM_TYPES: &[&str] = &[
            "ZABBIX_PASSIVE",
            "TRAP",
            "SIMPLE",
            "INTERNAL",
            "ZABBIX_ACTIVE",
            "EXTERNAL",
            "ODBC",
            "IPMI",
            "SSH",
            "TELNET",
            "CALCULATED",
            "JMX",
            "SNMP_TRAP",
            "DEPENDENT",
            "HTTP_AGENT",
            "SNMP_AGENT",
            "SCRIPT",
        ];
        const STEP_TYPES: &[&str] = &[
            "MULTIPLIER",
            "RTRIM",
            "LTRIM",
            "TRIM",
            "REGEX",
            "BOOL_TO_DECIMAL",
            "OCTAL_TO_DECIMAL",
            "HEX_TO_DECIMAL",
            "SIMPLE_CHANGE",
            "CHANGE_PER_SECOND",
            "XMLPATH",
            "JSONPATH",
            "IN_RANGE",
            "MATCHES_REGEX",
            "NOT_MATCHES_REGEX",
            "CHECK_JSON_ERROR",
            "CHECK_XML_ERROR",
            "CHECK_REGEX_ERROR",
            "CHECK_NOT_SUPPORTED",
            "DISCARD_UNCHANGED",
            "DISCARD_UNCHANGED_HEARTBEAT",
            "JAVASCRIPT",
            "PROMETHEUS_PATTERN",
            "PROMETHEUS_TO_JSON",
            "CSV_TO_JSON",
            "STR_REPLACE",
            "XML_TO_JSON",
        ];
        const VALUE_TYPES: &[&str] = &["FLOAT", "CHAR", "LOG", "UNSIGNED", "TEXT"];
        const NO_YES: &[&str] = &["NO", "YES"];
        const MACRO_TYPES: &[&str] = &["TEXT", "SECRET_TEXT", "VAULT"];
        const PRIORITIES: &[&str] = &[
            "NOT_CLASSIFIED",
            "INFO",
            "WARNING",
            "AVERAGE",
            "HIGH",
            "DISASTER",
        ];
        // An item, a prototype or a rule while it is open: its type and
        // whether it names a master item.
        struct Entry {
            name: String,
            kind: Option<String>,
            master: bool,
        }

        let xml = std::str::from_utf8(ZABBIX_TEMPLATE_XML).expect("template is utf8");
        let mut reader = Reader::from_str(xml);
        let mut buf = Vec::new();
        let mut path: Vec<String> = Vec::new();
        let mut open: Vec<Entry> = Vec::new();
        let (mut items, mut dependent) = (0usize, 0usize);
        let mut group_uuids = 0usize;
        let mut problems: Vec<String> = Vec::new();
        let mut macros_used: std::collections::BTreeSet<String> = Default::default();
        let mut macros_defined: std::collections::BTreeSet<String> = Default::default();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Eof) => break,
                Ok(Event::Start(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                    if matches!(name.as_str(), "item" | "item_prototype" | "discovery_rule") {
                        open.push(Entry {
                            name: name.clone(),
                            kind: None,
                            master: false,
                        });
                    }
                    path.push(name);
                }
                Ok(Event::End(_)) => {
                    let name = path.pop().unwrap_or_default();
                    if matches!(name.as_str(), "item" | "item_prototype" | "discovery_rule") {
                        let entry = open.pop().expect("an open entry");
                        items += 1;
                        match entry.kind.as_deref() {
                            None => problems.push(format!("a {} without a type", entry.name)),
                            Some("DEPENDENT") => {
                                dependent += 1;
                                if !entry.master {
                                    problems.push(format!(
                                        "a dependent {} without a master",
                                        entry.name
                                    ));
                                }
                            }
                            Some(_) => {}
                        }
                    }
                }
                Ok(Event::Text(t)) => {
                    let text = t.decode().expect("valid text").into_owned();
                    let at = path.join("/");
                    let leaf = path.last().map(String::as_str).unwrap_or_default();
                    let parent = path
                        .len()
                        .checked_sub(2)
                        .map(|i| path[i].as_str())
                        .unwrap_or_default();
                    let mut rest = text.as_str();
                    while let Some(start) = rest.find("{$") {
                        let Some(len) = rest[start..].find('}') else {
                            break;
                        };
                        macros_used.insert(rest[start..start + len + 1].to_string());
                        rest = &rest[start + len + 1..];
                    }
                    if (parent, leaf) == ("macro", "macro") {
                        macros_defined.insert(text.clone());
                    }
                    let check = |allowed: &[&str], problems: &mut Vec<String>| {
                        if !allowed.contains(&text.as_str()) {
                            problems.push(format!("{at} = {text}"));
                        }
                    };
                    match (parent, leaf) {
                        ("zabbix_export", "version") => {
                            assert_eq!(text, "6.0", "the template is for Zabbix 6.0")
                        }
                        ("item" | "item_prototype", "type") => {
                            check(ITEM_TYPES, &mut problems);
                            open.last_mut().expect("in an item").kind = Some(text.clone());
                        }
                        ("discovery_rule", "type") => {
                            // The rule takes the item types but a calculated
                            // and an SNMP trap one.
                            if matches!(text.as_str(), "CALCULATED" | "SNMP_TRAP") {
                                problems.push(format!("{at} = {text}"));
                            }
                            check(ITEM_TYPES, &mut problems);
                            open.last_mut().expect("in a rule").kind = Some(text.clone());
                        }
                        ("master_item", "key") => {
                            open.last_mut().expect("in an item").master = true;
                        }
                        ("step", "type") => check(STEP_TYPES, &mut problems),
                        (_, "value_type") => check(VALUE_TYPES, &mut problems),
                        (_, "verify_peer" | "verify_host" | "follow_redirects" | "allow_traps") => {
                            check(NO_YES, &mut problems)
                        }
                        ("macro", "type") => check(MACRO_TYPES, &mut problems),
                        ("trigger" | "trigger_prototype", "priority") => {
                            check(PRIORITIES, &mut problems)
                        }
                        ("macro", "uuid") => problems.push(format!("{at}: 6.0 takes no uuid here")),
                        (_, "uuid") => {
                            if text.len() != 32 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
                                problems.push(format!("{at} = {text}"));
                            }
                            if at == "zabbix_export/groups/group/uuid" {
                                group_uuids += 1;
                            }
                        }
                        _ => {}
                    }
                }
                Err(e) => panic!("template xml parse error: {e}"),
                _ => {}
            }
            buf.clear();
        }
        assert!(problems.is_empty(), "{problems:#?}");
        assert!(dependent > 0 && items > dependent);
        assert_eq!(group_uuids, 1, "6.0 wants the uuid of the template group");
        let undefined: Vec<_> = macros_used.difference(&macros_defined).collect();
        assert!(
            undefined.is_empty(),
            "macros used but not defined: {undefined:?}"
        );
        assert!(macros_used.contains("{$TENTAFLOW.BUS.BRIDGE_FAILING_FOR}"));
    }

    #[test]
    fn token_matches_accepts_only_the_exact_token() {
        assert!(token_matches("secret-token-value", "secret-token-value"));
        assert!(!token_matches("secret-token-valuex", "secret-token-value"));
        assert!(!token_matches("wrong", "secret-token-value"));
        assert!(!token_matches("", "secret-token-value"));
        // An empty `expected` never matches - including against an empty
        // `provided` (P3.7): "no token configured" must never look like "any
        // caller may provide the empty string".
        assert!(!token_matches("", ""));
    }

    fn fresh_db() -> DbPool {
        db::init(Path::new(":memory:")).expect("in-memory db")
    }

    fn test_cipher() -> SettingsCipher {
        SettingsCipher::new(&[7u8; 32])
    }

    /// Feature disabled (default) -> 404, regardless of any token header -
    /// the route does not exist until an operator turns it on.
    #[test]
    fn disabled_by_default_is_not_found() {
        let pool = fresh_db();
        let router_metrics = RouterMetrics::new();
        let mesh = MeshPeerStore::new();
        let resp = handle_request(
            "/v1/metrics/zabbix",
            Some("anything"),
            "203.0.113.1",
            &pool,
            &test_cipher(),
            &router_metrics,
            &mesh,
            "local-node",
        );
        assert_eq!(resp.status, StatusCode::NOT_FOUND);
        assert!(resp.body.is_empty());
    }

    #[test]
    fn wrong_bearer_is_unauthorized() {
        let pool = fresh_db();
        let cipher = test_cipher();
        db::repository::set_setting(&pool, "monitoring_zabbix_enabled", "1").expect("set enabled");
        db::repository::set_setting_secure(
            &pool,
            "monitoring_zabbix_token",
            "correct-token",
            &cipher,
        )
        .expect("set token");
        let router_metrics = RouterMetrics::new();
        let mesh = MeshPeerStore::new();
        let resp = handle_request(
            "/v1/metrics/zabbix",
            Some("wrong-token"),
            "203.0.113.4",
            &pool,
            &cipher,
            &router_metrics,
            &mesh,
            "local-node",
        );
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
        assert!(resp.body.is_empty());
    }
}
